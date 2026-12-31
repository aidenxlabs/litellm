//! Model group and deployment use cases (plan P10 Task 16; design §8.11.4, §6.3) over real
//! PostgreSQL: who may write which owner's rows, what a write validates, what it leaves behind.

use std::collections::{BTreeMap, BTreeSet};

use litellm_app::admin::credentials::CredentialDraft;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::admin::models::{
    DeploymentDraft, DeploymentPatch, GroupDraft, GroupPatch, ProbeTarget,
};
use litellm_domain::admission::models::{ModelGroupKind, WildcardPolicy};
use litellm_domain::admission::priority::{GroupAdmission, RequiredCapacity};
use litellm_domain::credential::CredentialKind;
use litellm_domain::ids::{CredentialId, EventId, ModelGroupId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint, FailedJobBilling};
use litellm_domain::usage::detail::EndpointFamily;
use litellm_infra_postgres::admin_models::PgModelAdminRepo;
use litellm_ports::admin::ModelAdminRepo;
use litellm_ports::tenancy::{AuditActorKind, AuditEntry};
use litellm_test_suite::http_fixture::HttpFixture;
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use super::model_rig::{Rig, VIDEO_MODEL, deployment_draft, group_draft, url};

fn paths(failure: &AdminFailure) -> Vec<String> {
    match failure {
        AdminFailure::Validation { fields } => fields.iter().map(|f| f.path.clone()).collect(),
        other => panic!("not a validation failure: {other:?}"),
    }
}

fn rename(name: &str) -> GroupPatch {
    GroupPatch {
        name: Some(name.to_owned()),
        ..GroupPatch::default()
    }
}

#[tokio::test]
async fn org_admin_manages_private_groups_not_global_and_global_by_platform_only() {
    let rig = Rig::new("models_scope", false).await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private-a").await;
    let global = rig.group(&rig.root, None, "global-1").await;

    // Creation: an organization's administrator creates for its own organization only.
    for (by, owner) in [
        (&rig.admin_a, Some(rig.org_b)),
        (&rig.admin_a, None),
        (&rig.member, Some(rig.org_a)),
        (&rig.viewer, Some(rig.org_a)),
    ] {
        assert_eq!(
            rig.models
                .create_group(by, group_draft(owner, "refused"))
                .await
                .unwrap_err(),
            AdminFailure::Forbidden
        );
    }

    // Reads of rows the caller may not see look like missing rows.
    assert_eq!(
        rig.models
            .get_group(&rig.admin_a, global.id)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
    assert_eq!(
        rig.models
            .get_group(&rig.admin_b, private.id)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
    assert_eq!(
        rig.models
            .get_group(&rig.member, private.id)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );

    // Writes to rows of another owner, and to rows that do not exist, are refused alike; only a
    // platform-wide writer learns a row is missing.
    assert_eq!(
        rig.models
            .update_group(&rig.admin_a, global.id, 1, rename("x"))
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.models
            .update_group(&rig.admin_b, private.id, 1, rename("x"))
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.models
            .delete_group(&rig.admin_b, private.id)
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    let missing = ModelGroupId::new(Ulid::new());
    assert_eq!(
        rig.models
            .update_group(&rig.admin_a, missing, 1, rename("x"))
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    assert_eq!(
        rig.models
            .update_group(&rig.root, missing, 1, rename("x"))
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );

    // Lists show each caller its own scope.
    let ids = |rows: Vec<litellm_app::admin::models::GroupRecord>| -> BTreeSet<ModelGroupId> {
        rows.into_iter().map(|g| g.id).collect()
    };
    assert_eq!(
        ids(rig
            .models
            .list_groups(&rig.admin_a, None, 50)
            .await
            .unwrap()),
        BTreeSet::from([private.id])
    );
    assert_eq!(
        ids(rig.models.list_groups(&rig.root, None, 50).await.unwrap()),
        BTreeSet::from([private.id, global.id])
    );
    assert!(
        rig.models
            .list_groups(&rig.member, None, 50)
            .await
            .unwrap()
            .is_empty()
    );

    // The owner edits and the platform edits anything; the global group is the platform's.
    let renamed = rig
        .models
        .update_group(&rig.admin_a, private.id, 1, rename("private-a2"))
        .await
        .unwrap();
    assert_eq!((renamed.name.as_str(), renamed.version), ("private-a2", 2));
    assert_eq!(
        rig.models
            .update_group(&rig.root, global.id, 1, rename("global-2"))
            .await
            .unwrap()
            .version,
        2
    );
    // A stale version is a conflict, not a lost update.
    assert_eq!(
        rig.models
            .update_group(&rig.admin_a, private.id, 1, rename("late"))
            .await
            .unwrap_err(),
        AdminFailure::VersionConflict
    );
    // A private group is never public; a group never changes kind.
    let public = GroupPatch {
        public: Some(true),
        ..GroupPatch::default()
    };
    assert_eq!(
        paths(
            &rig.models
                .update_group(&rig.admin_a, private.id, 2, public)
                .await
                .unwrap_err()
        ),
        ["public"]
    );
}

#[tokio::test]
async fn k8s_service_endpoint_is_platform_only_and_global_only() {
    let rig = Rig::new("models_k8s", false).await;
    let k8s: Endpoint = serde_json::from_value(json!({
        "kind": "k8s_service", "scheme": "http", "service_host": "models.ns.svc.cluster.local",
        "port": 8080, "allowed_cidrs": ["10.0.0.0/8"]
    }))
    .unwrap();
    let global = rig.group(&rig.root, None, "global").await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    let mut draft = deployment_draft(global.id, "https://unused.example.com");
    draft.endpoint = k8s.clone();
    // An organization's administrator cannot write the global group's deployments at all.
    assert_eq!(
        rig.models
            .create_deployment(&rig.admin_a, draft.clone())
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
    rig.models
        .create_deployment(&rig.root, draft)
        .await
        .unwrap();
    // A private deployment never has one, whoever writes it.
    let mut private_draft = deployment_draft(private.id, "https://unused.example.com");
    private_draft.endpoint = k8s;
    for by in [&rig.admin_a, &rig.root] {
        assert_eq!(
            paths(
                &rig.models
                    .create_deployment(by, private_draft.clone())
                    .await
                    .unwrap_err()
            ),
            ["endpoint"]
        );
    }
}

#[tokio::test]
async fn org_deployment_to_private_address_is_refused_at_write() {
    let rig = Rig::new("models_private_address", false).await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    for refused in [
        "http://127.0.0.1:11434",
        "http://10.1.2.3/v1",
        "http://192.168.0.9",
        "http://169.254.169.254/latest/meta-data",
        "http://100.64.0.1",
        "http://[::1]:8080",
        "http://localhost:8080",
    ] {
        let failure = rig
            .models
            .create_deployment(&rig.admin_a, deployment_draft(private.id, refused))
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"], "{refused} was accepted");
    }
    // The platform may point a global deployment at an internal address.
    let global = rig.group(&rig.root, None, "global").await;
    rig.models
        .create_deployment(
            &rig.root,
            deployment_draft(global.id, "http://127.0.0.1:11434"),
        )
        .await
        .unwrap();
    // A public address is accepted for the organization.
    rig.models
        .create_deployment(
            &rig.admin_a,
            deployment_draft(private.id, "https://93.184.216.34/v1"),
        )
        .await
        .unwrap();
    // The same refusal on update.
    let row = rig
        .models
        .list_deployments(&rig.admin_a, Some(private.id), None, 10)
        .await
        .unwrap()
        .remove(0);
    let patch = DeploymentPatch {
        endpoint: Some(url("http://10.0.0.1")),
        ..DeploymentPatch::default()
    };
    assert_eq!(
        paths(
            &rig.models
                .update_deployment(&rig.admin_a, row.id, row.version, patch)
                .await
                .unwrap_err()
        ),
        ["endpoint"]
    );
}

#[tokio::test]
async fn org_test_connection_to_private_address_is_refused() {
    let rig = Rig::new("models_probe_private", false).await;
    let upstream = HttpFixture::start(None).await.unwrap();
    for refused in [
        "http://10.0.0.5:11434".to_owned(),
        format!("http://127.0.0.1:{}/", upstream.port()),
    ] {
        let failure = rig
            .models
            .test_connection(
                &rig.admin_a,
                ProbeTarget::Draft {
                    owner_org: Some(rig.org_a),
                    provider: "ollama".to_owned(),
                    endpoint: url(&refused),
                    credential_secret: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"], "{refused} was probed");
    }
    assert_eq!(upstream.connections(), 0, "nothing connected");
    // Another organization's administrator cannot probe on this organization's behalf.
    assert_eq!(
        rig.models
            .test_connection(
                &rig.admin_b,
                ProbeTarget::Draft {
                    owner_org: Some(rig.org_a),
                    provider: "ollama".to_owned(),
                    endpoint: url("https://93.184.216.34"),
                    credential_secret: None,
                },
            )
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
}

#[tokio::test]
async fn test_connection_never_follows_a_redirect() {
    let rig = Rig::new("models_probe_redirect", false).await;
    let target = HttpFixture::start(None).await.unwrap();
    let redirecting = HttpFixture::start(Some(format!("http://127.0.0.1:{}/", target.port())))
        .await
        .unwrap();
    let probe = |path: &str| ProbeTarget::Draft {
        owner_org: None,
        provider: "ollama".to_owned(),
        endpoint: url(&format!("http://127.0.0.1:{}{path}", redirecting.port())),
        credential_secret: None,
    };
    let answered = rig
        .models
        .test_connection(&rig.root, probe("/redirect"))
        .await
        .unwrap();
    assert_eq!((answered.reachable, answered.status), (true, Some(302)));
    assert_eq!(target.connections(), 0, "the redirect was not followed");
    let plain = rig
        .models
        .test_connection(&rig.root, probe("/"))
        .await
        .unwrap();
    assert_eq!(plain.status, Some(200));
    // A saved deployment is checked the same way.
    let global = rig.group(&rig.root, None, "global").await;
    let saved = rig
        .models
        .create_deployment(
            &rig.root,
            deployment_draft(
                global.id,
                &format!("http://127.0.0.1:{}/redirect", redirecting.port()),
            ),
        )
        .await
        .unwrap();
    let summary = rig
        .models
        .test_connection(&rig.root, ProbeTarget::Saved(saved.id))
        .await
        .unwrap();
    assert_eq!(summary.status, Some(302));
    assert_eq!(target.connections(), 0);
}

#[tokio::test]
async fn ptu_and_tpm_must_be_positive_and_schema_check_maps_to_validation() {
    let rig = Rig::new("models_positive", false).await;
    let global = rig.group(&rig.root, None, "global").await;
    let mut draft = deployment_draft(global.id, "https://api.example.com");
    draft.ptu_count = Some(0);
    draft.tpm = Some(0);
    draft.rpm = Some(0);
    draft.cost_per_ptu_per_hour = Some(Decimal::new(-1, 0));
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.root, draft)
                .await
                .unwrap_err()
        ),
        ["rpm", "tpm", "ptu_count", "cost_per_ptu_per_hour"].map(str::to_owned)
    );
    // A valid capacity is stored.
    let mut ok = deployment_draft(global.id, "https://api.example.com");
    ok.ptu_count = Some(2);
    ok.tpm = Some(100_000);
    ok.rpm = Some(600);
    ok.cost_per_ptu_per_hour = Some(Decimal::new(125, 2));
    let row = rig.models.create_deployment(&rig.root, ok).await.unwrap();
    assert_eq!(
        (row.ptu_count, row.tpm, row.rpm),
        (Some(2), Some(100_000), Some(600))
    );
    // The embeddings batch may only lower what the adapter takes.
    let mut batch = deployment_draft(global.id, "https://api.example.com");
    batch.params = DeploymentParams {
        embeddings_max_batch: std::num::NonZeroU32::new(101),
        ..DeploymentParams::default()
    };
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.root, batch)
                .await
                .unwrap_err()
        ),
        ["params.embeddings_max_batch"]
    );
}

/// Ruling 132: a declared realtime transcription model without a price is refused at write.
#[tokio::test]
async fn realtime_transcription_model_without_price_is_validation_error() {
    let unpriced = Rig::new("models_transcription_unpriced", false).await;
    let group = unpriced.group(&unpriced.root, None, "global").await;
    let mut draft = deployment_draft(group.id, "https://api.example.com");
    draft.params = DeploymentParams {
        realtime_transcription_models: BTreeSet::from(["gpt-4o-transcribe".to_owned()]),
        ..DeploymentParams::default()
    };
    let refused = unpriced
        .models
        .create_deployment(&unpriced.root, draft.clone())
        .await
        .unwrap_err();
    assert!(
        paths(&refused)
            .iter()
            .any(|path| path == "params.realtime_transcription_models"),
        "{:?}",
        paths(&refused)
    );
    let priced = Rig::new("models_transcription_priced", true).await;
    let group = priced.group(&priced.root, None, "global").await;
    draft.group = group.id;
    priced
        .models
        .create_deployment(&priced.root, draft)
        .await
        .unwrap();
}

#[tokio::test]
async fn extra_endpoint_without_price_is_validation_error() {
    let unpriced = Rig::new("models_unpriced", false).await;
    let group = unpriced.group(&unpriced.root, None, "global").await;
    let mut draft = deployment_draft(group.id, "https://api.example.com");
    draft.params = DeploymentParams {
        extra_endpoints: BTreeSet::from([EndpointFamily::Images]),
        ..DeploymentParams::default()
    };
    assert_eq!(
        paths(
            &unpriced
                .models
                .create_deployment(&unpriced.root, draft.clone())
                .await
                .unwrap_err()
        ),
        ["params.extra_endpoints"]
    );
    let priced = Rig::new("models_priced", true).await;
    let group = priced.group(&priced.root, None, "global").await;
    draft.group = group.id;
    priced
        .models
        .create_deployment(&priced.root, draft)
        .await
        .unwrap();
}

#[tokio::test]
async fn credential_origin_binding_rejects_foreign_origin() {
    let rig = Rig::new("models_binding", false).await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    let bound = rig
        .api_key_credential(
            &rig.admin_a,
            Some(rig.org_a),
            "bound",
            Some("openai"),
            &["https://api.example.com"],
        )
        .await;
    let mut draft = deployment_draft(private.id, "https://other.example.org/v1");
    draft.credential = Some(bound);
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.admin_a, draft.clone())
                .await
                .unwrap_err()
        ),
        ["credential_id"]
    );
    // The provider the credential is bound to counts, aliases resolved.
    draft.endpoint = url("https://api.example.com/v1");
    draft.provider = "ollama".to_owned();
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.admin_a, draft.clone())
                .await
                .unwrap_err()
        ),
        ["credential_id"]
    );
    draft.provider = "aiohttp_openai".to_owned();
    let row = rig
        .models
        .create_deployment(&rig.admin_a, draft)
        .await
        .unwrap();
    assert_eq!(row.provider, "openai", "an alias is stored as its provider");
    // An organization never uses a global credential, nor another organization's.
    let global_credential = rig
        .api_key_credential(&rig.root, None, "platform-key", None, &[])
        .await;
    let foreign = rig
        .api_key_credential(&rig.admin_b, Some(rig.org_b), "foreign", None, &[])
        .await;
    for credential in [global_credential, foreign] {
        let mut refused = deployment_draft(private.id, "https://api.example.com");
        refused.credential = Some(credential);
        assert_eq!(
            paths(
                &rig.models
                    .create_deployment(&rig.admin_a, refused)
                    .await
                    .unwrap_err()
            ),
            ["credential_id"]
        );
    }
    // And a global deployment never uses an organization's credential.
    let global = rig.group(&rig.root, None, "global").await;
    let mut cross = deployment_draft(global.id, "https://api.example.com");
    cross.credential = Some(bound);
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.root, cross)
                .await
                .unwrap_err()
        ),
        ["credential_id"]
    );
}

fn reserving(classes: &[(&str, i64)]) -> GroupAdmission {
    GroupAdmission {
        priority_reservation: classes
            .iter()
            .map(|(class, tenths)| ((*class).to_owned(), Decimal::new(*tenths, 1)))
            .collect::<BTreeMap<_, _>>(),
        ..GroupAdmission::default()
    }
}

#[tokio::test]
async fn an_administrator_sets_and_clears_the_reserved_shares() {
    let rig = Rig::new("models_reserved_shares", false).await;
    let mut draft = group_draft(None, "reserved");
    draft.admission = reserving(&[("gold", 4)]);
    let group = rig.models.create_group(&rig.root, draft).await.unwrap();
    assert_eq!(group.admission, reserving(&[("gold", 4)]));
    let patch = |admission| GroupPatch {
        admission: Some(admission),
        ..GroupPatch::default()
    };
    let wider = reserving(&[("gold", 4), ("silver", 2), ("bronze", 1)]);
    let widened = rig
        .models
        .update_group(&rig.root, group.id, group.version, patch(wider.clone()))
        .await
        .unwrap();
    assert_eq!(widened.admission, wider);
    let narrowed = rig
        .models
        .update_group(
            &rig.root,
            group.id,
            widened.version,
            patch(reserving(&[("gold", 4)])),
        )
        .await
        .unwrap();
    assert_eq!(narrowed.admission, reserving(&[("gold", 4)]));
    let removed = rig
        .models
        .update_group(
            &rig.root,
            group.id,
            narrowed.version,
            patch(GroupAdmission::default()),
        )
        .await
        .unwrap();
    assert!(removed.admission.priority_reservation.is_empty());
}

#[tokio::test]
async fn write_bumps_scope_revision_and_snapshot_follows() {
    let rig = Rig::new("models_revision", false).await;
    let (org_before, global_before) = (
        rig.revision(Some(rig.org_a)).await,
        rig.revision(None).await,
    );
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    assert_eq!(rig.revision(Some(rig.org_a)).await, org_before + 1);
    assert_eq!(
        rig.revision(None).await,
        global_before,
        "another scope is untouched"
    );
    let deployment = rig
        .models
        .create_deployment(
            &rig.admin_a,
            deployment_draft(private.id, "https://api.example.com"),
        )
        .await
        .unwrap();
    assert_eq!(rig.revision(Some(rig.org_a)).await, org_before + 2);
    rig.models
        .set_enabled(&rig.admin_a, deployment.id, None, false)
        .await
        .unwrap();
    assert_eq!(rig.revision(Some(rig.org_a)).await, org_before + 3);
    rig.group(&rig.root, None, "global").await;
    assert_eq!(rig.revision(None).await, global_before + 1);
    // The configuration the data plane loads next holds the writes.
    let snapshot = rig.snapshot().await;
    let org = &snapshot.orgs[&rig.org_a];
    assert_eq!(
        org.model_groups
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        ["private"]
    );
    assert_eq!(org.deployments.len(), 1);
    assert!(
        !org.deployments[0].enabled,
        "the disable is in the snapshot"
    );
    assert_eq!(
        snapshot
            .global
            .model_groups
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        ["global"]
    );
    let actions = rig.audit_actions().await;
    for expected in [
        "model_group.create",
        "deployment.create",
        "deployment.disable",
    ] {
        assert!(
            actions.iter().any(|a| a == expected),
            "no {expected} in {actions:?}"
        );
    }
    // A refused write leaves no revision and no audit row behind.
    let revision = rig.revision(Some(rig.org_a)).await;
    let audited = rig.audit_actions().await.len();
    rig.models
        .create_deployment(
            &rig.admin_a,
            deployment_draft(private.id, "http://10.0.0.1"),
        )
        .await
        .unwrap_err();
    assert_eq!(rig.revision(Some(rig.org_a)).await, revision);
    assert_eq!(rig.audit_actions().await.len(), audited);
}

#[tokio::test]
async fn delete_global_group_referenced_by_fallback_is_refused() {
    let rig = Rig::new("models_delete_fallback", false).await;
    let primary = rig.group(&rig.root, None, "primary").await;
    let backup = rig.group(&rig.root, None, "backup").await;
    rig.models
        .create_deployment(
            &rig.root,
            deployment_draft(backup.id, "https://api.example.com"),
        )
        .await
        .unwrap();
    let draft = litellm_app::admin::routing::FallbackDraft {
        generic: vec![litellm_app::admin::routing::GroupRef::Id(backup.id)],
        ..Default::default()
    };
    rig.routing
        .put_fallbacks(&rig.root, primary.id, 1, draft)
        .await
        .unwrap();
    assert_eq!(
        rig.models
            .delete_group(&rig.root, backup.id)
            .await
            .unwrap_err(),
        AdminFailure::CascadeConflict {
            kind: "fallback".to_owned(),
            count: 1
        }
    );
    // Once no chain names it the group goes, with its deployments.
    rig.routing
        .put_fallbacks(&rig.root, primary.id, 2, Default::default())
        .await
        .unwrap();
    rig.models.delete_group(&rig.root, backup.id).await.unwrap();
    assert!(
        rig.models
            .list_deployments(&rig.root, Some(backup.id), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        rig.models
            .get_group(&rig.root, backup.id)
            .await
            .unwrap_err(),
        AdminFailure::NotFound
    );
}

/// Design §8.3 and §8.23.18, ruling 126: a group a budget chain names is referenced like one any
/// other chain names; the chain round-trips through the fallbacks resource.
#[tokio::test]
async fn delete_group_named_only_by_a_budget_chain_is_refused() {
    let rig = Rig::new("models_delete_budget_fallback", false).await;
    let primary = rig.group(&rig.root, None, "primary").await;
    let backup = rig.group(&rig.root, None, "backup").await;
    let draft = litellm_app::admin::routing::FallbackDraft {
        budget: vec![litellm_app::admin::routing::GroupRef::Name(
            "backup".to_owned(),
        )],
        ..Default::default()
    };
    let (chains, _) = rig
        .routing
        .put_fallbacks(&rig.root, primary.id, 1, draft)
        .await
        .unwrap();
    assert_eq!(chains.budget, vec![backup.id]);
    assert!(chains.generic.is_empty());
    assert_eq!(
        rig.models
            .delete_group(&rig.root, backup.id)
            .await
            .unwrap_err(),
        AdminFailure::CascadeConflict {
            kind: "fallback".to_owned(),
            count: 1
        }
    );
}

#[tokio::test]
async fn alias_collision_with_another_group_is_refused() {
    let rig = Rig::new("models_alias", false).await;
    let mut first = group_draft(Some(rig.org_a), "alpha");
    first.aliases = vec!["fast".to_owned()];
    let alpha = rig.models.create_group(&rig.admin_a, first).await.unwrap();
    // Another alias or a name equal to an existing alias or name, in the same owner.
    let mut alias_clash = group_draft(Some(rig.org_a), "beta");
    alias_clash.aliases = vec!["fast".to_owned()];
    assert_eq!(
        paths(
            &rig.models
                .create_group(&rig.admin_a, alias_clash)
                .await
                .unwrap_err()
        ),
        ["name"]
    );
    assert_eq!(
        paths(
            &rig.models
                .create_group(&rig.admin_a, group_draft(Some(rig.org_a), "fast"))
                .await
                .unwrap_err()
        ),
        ["name"]
    );
    let mut to_name = group_draft(Some(rig.org_a), "beta");
    to_name.aliases = vec!["alpha".to_owned()];
    assert_eq!(
        paths(
            &rig.models
                .create_group(&rig.admin_a, to_name)
                .await
                .unwrap_err()
        ),
        ["name"]
    );
    // The same names in another organization do not collide.
    let mut other = group_draft(Some(rig.org_b), "beta");
    other.aliases = vec!["fast".to_owned()];
    rig.models.create_group(&rig.admin_b, other).await.unwrap();
    // Setting an alias on an existing group is checked the same way.
    let beta = rig
        .models
        .create_group(&rig.admin_a, group_draft(Some(rig.org_a), "gamma"))
        .await
        .unwrap();
    let patch = GroupPatch {
        aliases: Some(vec!["fast".to_owned()]),
        ..GroupPatch::default()
    };
    assert_eq!(
        paths(
            &rig.models
                .update_group(&rig.admin_a, beta.id, 1, patch)
                .await
                .unwrap_err()
        ),
        ["name"]
    );
    // A group's own aliases are not a collision with itself.
    let keep = GroupPatch {
        aliases: Some(vec!["fast".to_owned(), "quick".to_owned()]),
        ..GroupPatch::default()
    };
    assert_eq!(
        rig.models
            .update_group(&rig.admin_a, alpha.id, 1, keep)
            .await
            .unwrap()
            .aliases,
        ["fast", "quick"]
    );
}

#[test]
fn a_family_is_priced_by_its_own_metered_units() {
    use litellm_app::admin::models::family_priced;
    use litellm_domain::cost::price::Prices;
    let none = Prices::default();
    // A family that meters a unit needs a price for it; one that meters nothing needs none.
    for metered in [
        EndpointFamily::Chat,
        EndpointFamily::Images,
        EndpointFamily::Audio,
        EndpointFamily::Rerank,
        EndpointFamily::Ocr,
        EndpointFamily::Search,
        EndpointFamily::Video,
    ] {
        assert!(!family_priced(&none, metered), "{metered:?} is unpriced");
    }
    for free in [
        EndpointFamily::Files,
        EndpointFamily::Batches,
        EndpointFamily::Passthrough,
    ] {
        assert!(family_priced(&none, free), "{free:?} meters nothing");
    }

    // Prices with rates: a family is priced by the units it bills and by no other.
    let priced = |entry: serde_json::Value| {
        litellm_domain::cost::lower::lower_override_entry(entry.as_object().unwrap())
            .unwrap()
            .prices
    };
    let tokens =
        priced(json!({"input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002}));
    for family in [
        EndpointFamily::Chat,
        EndpointFamily::Messages,
        EndpointFamily::Embeddings,
        EndpointFamily::Rerank,
    ] {
        assert!(family_priced(&tokens, family), "{family:?} bills tokens");
    }
    for unrelated in [
        EndpointFamily::Images,
        EndpointFamily::Ocr,
        EndpointFamily::Video,
    ] {
        assert!(
            !family_priced(&tokens, unrelated),
            "{unrelated:?} bills units other than tokens"
        );
    }
    let images = priced(json!({"output_cost_per_image": 0.02}));
    assert!(family_priced(&images, EndpointFamily::Images));
    assert!(!family_priced(&images, EndpointFamily::Chat));
    let pages = priced(json!({"ocr_cost_per_page": 0.001}));
    assert!(family_priced(&pages, EndpointFamily::Ocr));
    assert!(!family_priced(&pages, EndpointFamily::Chat));
    // A family that bills nothing is priced whatever the entry holds.
    assert!(family_priced(&tokens, EndpointFamily::Files));
}

async fn account_of(
    rig: &Rig,
    owner: Option<litellm_domain::ids::OrgId>,
    name: &str,
) -> litellm_domain::ids::SubscriptionAccountId {
    let id = Ulid::new();
    sqlx::query!(
        "INSERT INTO subscription_accounts (id, owner_org, name, provider, account_id, monthly_fee, billing_period_start)
         VALUES ($1, $2, $3, 'chatgpt', $3, 20, '2026-01-01'::date)",
        litellm_infra_postgres::ids::to_uuid(id),
        owner.map(|o| litellm_infra_postgres::ids::to_uuid(o.ulid())),
        name,
    )
    .execute(&rig.pool)
    .await
    .unwrap();
    litellm_domain::ids::SubscriptionAccountId::new(id)
}

#[tokio::test]
async fn a_deployment_is_covered_only_by_an_account_of_its_own_owner() {
    let rig = Rig::new("models_subscription", false).await;
    let private = rig
        .group(&rig.admin_a, Some(rig.org_a), "private-sub")
        .await;
    let global = rig.group(&rig.root, None, "global-sub").await;
    let own = account_of(&rig, Some(rig.org_a), "own").await;
    let foreign = account_of(&rig, Some(rig.org_b), "foreign").await;
    let platform = account_of(&rig, None, "platform").await;
    let org_row = rig
        .models
        .create_deployment(
            &rig.admin_a,
            deployment_draft(private.id, "https://93.184.216.34/v1"),
        )
        .await
        .unwrap();
    let global_row = rig
        .models
        .create_deployment(
            &rig.root,
            deployment_draft(global.id, "https://93.184.216.34/v2"),
        )
        .await
        .unwrap();
    let cover = |account| DeploymentPatch {
        subscription_account: Some(account),
        ..DeploymentPatch::default()
    };

    // An organization's deployment takes its own organization's account only: not another
    // organization's, not a gateway-wide one, not one that does not exist.
    for refused in [
        foreign,
        platform,
        litellm_domain::ids::SubscriptionAccountId::new(Ulid::new()),
    ] {
        let failure = rig
            .models
            .update_deployment(
                &rig.admin_a,
                org_row.id,
                org_row.version,
                cover(Some(refused)),
            )
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["subscription_account_id"]);
    }
    let covered = rig
        .models
        .update_deployment(&rig.admin_a, org_row.id, org_row.version, cover(Some(own)))
        .await
        .unwrap();
    assert_eq!(covered.subscription_account, Some(own));
    let stored = sqlx::query_scalar!(
        "SELECT subscription_account_id FROM deployments WHERE id = $1",
        litellm_infra_postgres::ids::to_uuid(org_row.id.ulid())
    )
    .fetch_one(&rig.pool)
    .await
    .unwrap();
    assert_eq!(
        stored,
        Some(litellm_infra_postgres::ids::to_uuid(own.ulid()))
    );

    // A gateway-wide deployment takes a gateway-wide account, and an organization's
    // administrator cannot write it at all.
    let denied = rig
        .models
        .update_deployment(
            &rig.admin_a,
            global_row.id,
            global_row.version,
            cover(Some(platform)),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        denied,
        AdminFailure::NotFound | AdminFailure::Forbidden
    ));
    let failure = rig
        .models
        .update_deployment(
            &rig.root,
            global_row.id,
            global_row.version,
            cover(Some(own)),
        )
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["subscription_account_id"]);
    rig.models
        .update_deployment(
            &rig.root,
            global_row.id,
            global_row.version,
            cover(Some(platform)),
        )
        .await
        .unwrap();

    // The coverage ends with a null.
    let uncovered = rig
        .models
        .update_deployment(&rig.admin_a, org_row.id, covered.version, cover(None))
        .await
        .unwrap();
    assert_eq!(uncovered.subscription_account, None);
}

#[tokio::test]
async fn lar1_type_is_validated_stored_patched_and_cleared() {
    let rig = Rig::new("models_lar1_type", false).await;
    let group = rig.group(&rig.admin_a, Some(rig.org_a), "lar1-group").await;
    // A value that is not one of the four deployment types is refused with its field path.
    let mut bad = deployment_draft(group.id, "https://93.184.216.34/v1");
    bad.lar1_type = Some("cloud-medium".to_owned());
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.admin_a, bad)
                .await
                .unwrap_err()
        ),
        ["lar1_type"]
    );
    let mut draft = deployment_draft(group.id, "https://93.184.216.34/v1");
    draft.lar1_type = Some("local".to_owned());
    let created = rig
        .models
        .create_deployment(&rig.admin_a, draft)
        .await
        .unwrap();
    assert_eq!(created.lar1_type.as_deref(), Some("local"));
    // Patching: another valid type, an invalid one, then null clears it.
    let patch = |value| DeploymentPatch {
        lar1_type: Some(value),
        ..DeploymentPatch::default()
    };
    let changed = rig
        .models
        .update_deployment(
            &rig.admin_a,
            created.id,
            created.version,
            patch(Some("deep".to_owned())),
        )
        .await
        .unwrap();
    assert_eq!(changed.lar1_type.as_deref(), Some("deep"));
    assert_eq!(
        paths(
            &rig.models
                .update_deployment(
                    &rig.admin_a,
                    created.id,
                    changed.version,
                    patch(Some("x".to_owned()))
                )
                .await
                .unwrap_err()
        ),
        ["lar1_type"]
    );
    let cleared = rig
        .models
        .update_deployment(&rig.admin_a, created.id, changed.version, patch(None))
        .await
        .unwrap();
    assert_eq!(cleared.lar1_type, None);
    // Another organization's admin cannot write it: the same authority as every deployment field.
    assert_eq!(
        rig.models
            .update_deployment(
                &rig.admin_b,
                created.id,
                cleared.version,
                patch(Some("local".to_owned()))
            )
            .await
            .unwrap_err(),
        AdminFailure::Forbidden
    );
}

#[tokio::test]
async fn a_stored_routing_policy_that_no_longer_validates_blocks_group_edits_with_the_routing_path()
{
    let rig = Rig::new("models_routing_check", false).await;
    let group = rig.group(&rig.root, None, "global-routing").await;
    // A policy stored by an earlier version: the lar1 strategy with thresholds out of order.
    let stored = json!({
        "strategy": "lar1",
        "strategy_args": {"confidence_threshold_low": 0.8, "confidence_threshold_medium": 0.5}
    });
    sqlx::query!(
        "UPDATE model_groups SET routing_policy = $2 WHERE id = $1",
        litellm_infra_postgres::ids::to_uuid(group.id.ulid()),
        stored
    )
    .execute(&rig.pool)
    .await
    .unwrap();
    let failure = rig
        .models
        .update_group(&rig.root, group.id, 1, rename("global-routing-2"))
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["routing"]);
    assert!(
        matches!(&failure, AdminFailure::Validation { fields } if fields[0].reason.contains("lar1 thresholds"))
    );
}

/// A video deployment must declare `failed_job_billing` (user ruling 76): an exact deployment of a
/// model priced for video seconds, and a wildcard deployment whose adapter serves video jobs. A
/// wildcard deployment of an adapter without video, and a declared one, are accepted.
#[tokio::test]
async fn video_deployment_without_failed_job_billing_is_validation_error() {
    let rig = Rig::new("models_video_billing", false).await;
    let declared = DeploymentParams {
        failed_job_billing: Some(FailedJobBilling::Charged),
        ..DeploymentParams::default()
    };
    let exact = rig.group(&rig.root, None, "video").await;
    let mut draft = deployment_draft(exact.id, "https://api.example.com");
    draft.upstream_model = VIDEO_MODEL.to_owned();
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.root, draft.clone())
                .await
                .unwrap_err()
        ),
        ["params.failed_job_billing"]
    );
    draft.params = declared.clone();
    rig.models
        .create_deployment(&rig.root, draft)
        .await
        .unwrap();

    let mut wildcard_group = group_draft(None, "openai/*");
    wildcard_group.kind = ModelGroupKind::Wildcard;
    wildcard_group.wildcard = Some(WildcardPolicy::default());
    let wildcard = rig
        .models
        .create_group(&rig.root, wildcard_group)
        .await
        .unwrap();
    let mut draft = deployment_draft(wildcard.id, "https://api.example.com");
    draft.upstream_model = "{capture}".to_owned();
    assert_eq!(
        paths(
            &rig.models
                .create_deployment(&rig.root, draft.clone())
                .await
                .unwrap_err()
        ),
        ["params.failed_job_billing"]
    );
    let mut without_video = draft.clone();
    without_video.provider = "ollama".to_owned();
    rig.models
        .create_deployment(&rig.root, without_video)
        .await
        .unwrap();
    draft.params = declared;
    rig.models
        .create_deployment(&rig.root, draft)
        .await
        .unwrap();
}

fn capacity_rule(value: serde_json::Value) -> RequiredCapacity {
    serde_json::from_value(value).unwrap()
}

/// Ruling 186 (old `enforce_rpm_tpm_on_model_add`): a new deployment declares what
/// `[admin.required_capacity]` requires for its group name and provider, and a change may not clear
/// a required field it declared.
#[tokio::test]
async fn a_deployment_without_the_capacity_the_rule_requires_is_refused_naming_the_field() {
    let mut rig = Rig::new("models_required_capacity", false).await;
    rig.models = rig.models.with_required_capacity(capacity_rule(json!({
        "default": ["tpm"],
        "providers": {"anthropic": []},
        "models": {"strict-*": ["rpm", "tpm"]},
    })));
    let open = rig.group(&rig.root, None, "open").await;
    let refused = rig
        .models
        .create_deployment(
            &rig.root,
            deployment_draft(open.id, "https://api.example.com"),
        )
        .await
        .unwrap_err();
    assert_eq!(paths(&refused), ["tpm"]);
    // A provider entry with nothing in it requires nothing.
    let mut exempt = deployment_draft(open.id, "https://api.example.com");
    exempt.provider = "anthropic".to_owned();
    rig.models
        .create_deployment(&rig.root, exempt)
        .await
        .unwrap();
    let mut declared = deployment_draft(open.id, "https://api.example.com");
    declared.tpm = Some(1_000);
    let row = rig
        .models
        .create_deployment(&rig.root, declared)
        .await
        .unwrap();
    let cleared = rig
        .models
        .update_deployment(
            &rig.root,
            row.id,
            row.version,
            DeploymentPatch {
                tpm: Some(None),
                ..DeploymentPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(paths(&cleared), ["tpm"]);
    // The entry of the group name wins over the default.
    let strict = rig.group(&rig.root, None, "strict-1").await;
    let mut only_tpm = deployment_draft(strict.id, "https://api.example.com");
    only_tpm.tpm = Some(1_000);
    let refused = rig
        .models
        .create_deployment(&rig.root, only_tpm)
        .await
        .unwrap_err();
    assert_eq!(paths(&refused), ["rpm"]);
}

#[tokio::test]
async fn without_the_rule_a_deployment_needs_no_capacity() {
    let rig = Rig::new("models_required_capacity_off", false).await;
    let open = rig.group(&rig.root, None, "open").await;
    let row = rig
        .models
        .create_deployment(
            &rig.root,
            deployment_draft(open.id, "https://api.example.com"),
        )
        .await
        .unwrap();
    assert_eq!((row.rpm, row.tpm), (None, None));
}

#[tokio::test]
async fn renaming_a_group_into_a_stricter_entry_needs_its_deployments_to_declare_it() {
    let mut rig = Rig::new("models_required_capacity_rename", false).await;
    rig.models = rig.models.with_required_capacity(capacity_rule(json!({
        "default": [],
        "models": {"strict-*": ["rpm"]},
    })));
    let group = rig.group(&rig.root, None, "open").await;
    let row = rig
        .models
        .create_deployment(
            &rig.root,
            deployment_draft(group.id, "https://api.example.com"),
        )
        .await
        .unwrap();
    let refused = rig
        .models
        .update_group(&rig.root, group.id, group.version, rename("strict-1"))
        .await
        .unwrap_err();
    assert_eq!(paths(&refused), ["name"]);
    rig.models
        .update_deployment(
            &rig.root,
            row.id,
            row.version,
            DeploymentPatch {
                rpm: Some(Some(60)),
                ..DeploymentPatch::default()
            },
        )
        .await
        .unwrap();
    let version = rig
        .models
        .get_group(&rig.root, group.id)
        .await
        .unwrap()
        .version;
    let renamed = rig
        .models
        .update_group(&rig.root, group.id, version, rename("strict-1"))
        .await
        .unwrap();
    assert_eq!(renamed.name, "strict-1");
}

/// A gateway without a price catalog has no model to offer; a name no adapter answers to is refused
/// all the same.
#[tokio::test]
async fn models_are_offered_from_a_catalog_and_for_a_known_provider_only() {
    let rig = Rig::new("models_offered", false).await;
    for provider in [None, Some("openai"), Some("aiohttp_openai")] {
        assert_eq!(
            rig.models.catalog_models(provider).unwrap(),
            [""; 0],
            "{provider:?}"
        );
    }
    let refused = rig.models.catalog_models(Some("nobody")).unwrap_err();
    assert_eq!(paths(&refused), ["provider"]);
}

// ---- What a provider needs of a deployment, as the server's own adapters declare it ----

fn draft_of(
    group: ModelGroupId,
    provider: &str,
    model: &str,
    base: &str,
    params: &[(&str, &str)],
) -> DeploymentDraft {
    DeploymentDraft {
        provider: provider.to_owned(),
        upstream_model: model.to_owned(),
        params: provider_params(params),
        ..deployment_draft(group, base)
    }
}

fn provider_params(pairs: &[(&str, &str)]) -> DeploymentParams {
    DeploymentParams {
        provider: pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        ..DeploymentParams::default()
    }
}

async fn stored(rig: &Rig, name: &str, kind: CredentialKind, payload: &str) -> CredentialId {
    let draft = CredentialDraft {
        owner_org: None,
        name: name.to_owned(),
        kind,
        payload: SecretValue::new(payload),
        allowed_provider: None,
        allowed_origins: Vec::new(),
        base_url: None,
    };
    rig.credentials.create(&rig.root, draft).await.unwrap().id
}

const OWN: &str = "https://model.internal.example";
const KEY: &str = r#"{"api_key":"sk-test-canary-0123456789"}"#;

/// A provider, a model of it and the parameters of a deployment.
type Called = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

#[tokio::test]
async fn a_deployment_without_a_parameter_its_provider_needs_is_refused_naming_it() {
    let rig = Rig::of_the_server("models_needs").await;
    let group = rig.group(&rig.root, None, "needs").await;
    let refusals: [(Called, &[&str]); 4] = [
        (
            ("vertex_ai", "gemini", &[]),
            &["params.provider.project", "params.provider.location"],
        ),
        (
            ("vertex", "gemini", &[("project", "p"), ("location", " ")]),
            &["params.provider.location"],
        ),
        (
            ("watsonx", "ibm/granite", &[]),
            &["params.provider.project_id"],
        ),
        (("aws_polly", "neural", &[]), &["params.provider.region"]),
    ];
    for ((provider, model, params), expected) in refusals {
        let draft = draft_of(group.id, provider, model, OWN, params);
        let failure = rig
            .models
            .create_deployment(&rig.root, draft)
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), expected, "{provider}");
    }
    let accepted: [Called; 5] = [
        (
            "vertex_ai",
            "gemini",
            &[("project", "p"), ("location", "us-central1")],
        ),
        ("watsonx", "ibm/granite", &[("space_id", "s")]),
        ("watsonx", "deployment/x", &[]),
        ("aws_polly", "neural", &[("region", "eu-west-1")]),
        ("openai", "gpt-test", &[]),
    ];
    for (provider, model, params) in accepted {
        let draft = draft_of(group.id, provider, model, OWN, params);
        rig.models
            .create_deployment(&rig.root, draft)
            .await
            .unwrap();
    }
}

/// The model of a wildcard group is known only when a request names it, so nothing is said of what
/// depends on it.
#[tokio::test]
async fn a_wildcard_deployment_is_not_refused_for_what_its_model_may_say() {
    let rig = Rig::of_the_server("models_needs_wildcard").await;
    let draft = GroupDraft {
        kind: ModelGroupKind::Wildcard,
        wildcard: Some(serde_json::from_value::<WildcardPolicy>(json!({})).unwrap()),
        ..group_draft(None, "ibm/*")
    };
    let group = rig.models.create_group(&rig.root, draft).await.unwrap();
    let draft = draft_of(group.id, "watsonx", "{capture}", OWN, &[]);
    rig.models
        .create_deployment(&rig.root, draft)
        .await
        .unwrap();
}

/// Bedrock signs with a region only under an AWS identity, and a deployment without a credential
/// may be called with a key of the request.
#[tokio::test]
async fn a_bedrock_deployment_needs_a_region_only_for_an_aws_credential() {
    let rig = Rig::of_the_server("models_needs_bedrock").await;
    let group = rig.group(&rig.root, None, "bedrock").await;
    let aws = stored(&rig, "aws", CredentialKind::Aws, "{}").await;
    let key = stored(&rig, "key", CredentialKind::ApiKey, KEY).await;
    let with = |credential| DeploymentDraft {
        credential,
        ..draft_of(group.id, "bedrock", "claude", OWN, &[])
    };
    let failure = rig
        .models
        .create_deployment(&rig.root, with(Some(aws)))
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["params.provider.region"]);
    for credential in [Some(key), None] {
        rig.models
            .create_deployment(&rig.root, with(credential))
            .await
            .unwrap();
    }
}

/// Whoever names a credential of another owner learns nothing about it, whatever its kind is.
#[tokio::test]
async fn the_kind_of_a_credential_of_another_owner_is_not_told() {
    let rig = Rig::of_the_server("models_needs_foreign").await;
    let group = rig
        .group(&rig.admin_a, Some(rig.org_a), "foreign-kinds")
        .await;
    let key = stored(&rig, "key", CredentialKind::ApiKey, KEY).await;
    let aws = stored(&rig, "aws", CredentialKind::Aws, "{}").await;
    let place = [("project", "p"), ("location", "us-central1")];
    for draft in [
        draft_of(group.id, "vertex_ai", "gemini", OWN, &place),
        draft_of(group.id, "bedrock", "claude", OWN, &[]),
    ] {
        for credential in [key, aws] {
            let draft = DeploymentDraft {
                credential: Some(credential),
                ..draft.clone()
            };
            let failure = rig
                .models
                .create_deployment(&rig.admin_a, draft)
                .await
                .unwrap_err();
            assert_eq!(paths(&failure), ["credential_id"], "{failure:?}");
        }
    }
}

#[tokio::test]
async fn a_deployment_takes_a_credential_only_of_a_kind_its_provider_takes() {
    let rig = Rig::of_the_server("models_needs_kind").await;
    let group = rig.group(&rig.root, None, "kinds").await;
    let key = stored(&rig, "key", CredentialKind::ApiKey, KEY).await;
    let place = [("project", "p"), ("location", "us-central1")];
    let vertex = draft_of(group.id, "vertex_ai", "gemini", OWN, &place);
    let failure = rig
        .models
        .create_deployment(
            &rig.root,
            DeploymentDraft {
                credential: Some(key),
                ..vertex.clone()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["credential_id"]);
    let row = rig
        .models
        .create_deployment(&rig.root, vertex)
        .await
        .unwrap();
    let patch = DeploymentPatch {
        credential: Some(Some(key)),
        ..DeploymentPatch::default()
    };
    let failure = rig
        .models
        .update_deployment(&rig.root, row.id, row.version, patch)
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["credential_id"]);

    // Only the provider changes, and the credential that stays is of a kind the new one refuses.
    let openai = DeploymentDraft {
        credential: Some(key),
        ..draft_of(group.id, "openai", "gpt-test", OWN, &place)
    };
    let row = rig
        .models
        .create_deployment(&rig.root, openai)
        .await
        .unwrap();
    let patch = DeploymentPatch {
        provider: Some("vertex_ai".to_owned()),
        ..DeploymentPatch::default()
    };
    let failure = rig
        .models
        .update_deployment(&rig.root, row.id, row.version, patch)
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["credential_id"]);

    // The key is ignored by a provider that needs none, before and after a change.
    let petals = DeploymentDraft {
        credential: Some(key),
        ..draft_of(group.id, "petals", "llama", OWN, &[])
    };
    let row = rig
        .models
        .create_deployment(&rig.root, petals)
        .await
        .unwrap();
    let patch = DeploymentPatch {
        upstream_model: Some("llama-2".to_owned()),
        ..DeploymentPatch::default()
    };
    rig.models
        .update_deployment(&rig.root, row.id, row.version, patch)
        .await
        .unwrap();
}

/// A deployment saved before its parameters were checked keeps working on what it is: its weight
/// and limits change, and what it already says may be sent back. Changing how it is called is not
/// possible without what it lacks.
#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = "the management API does not write a deployment that lacks a parameter"
)]
async fn a_deployment_that_lacks_a_parameter_is_refused_only_when_its_calls_change() {
    let rig = Rig::of_the_server("models_needs_old").await;
    let group = rig.group(&rig.root, None, "old").await;
    let place = [("project", "p"), ("location", "us-central1")];
    let draft = draft_of(group.id, "vertex_ai", "gemini", OWN, &place);
    let row = rig
        .models
        .create_deployment(&rig.root, draft)
        .await
        .unwrap();
    sqlx::query("UPDATE deployments SET params = params #- '{provider,location}' WHERE id = $1")
        .bind(litellm_infra_postgres::ids::to_uuid(row.id.ulid()))
        .execute(&rig.pool)
        .await
        .unwrap();
    let old = rig.models.get_deployment(&rig.root, row.id).await.unwrap();
    assert_eq!(old.params, provider_params(&[("project", "p")]));

    let same = DeploymentPatch {
        provider: Some("vertex".to_owned()),
        endpoint: Some(old.endpoint.clone()),
        upstream_model: Some(old.upstream_model.clone()),
        params: Some(old.params.clone()),
        credential: Some(None),
        weight: Some(7),
        rpm: Some(Some(60)),
        ..DeploymentPatch::default()
    };
    let next = rig
        .models
        .update_deployment(&rig.root, old.id, old.version, same)
        .await
        .unwrap();
    assert_eq!((next.weight, next.rpm), (7, Some(60)));

    let changes = [
        DeploymentPatch {
            upstream_model: Some("gemini-2".to_owned()),
            ..DeploymentPatch::default()
        },
        DeploymentPatch {
            endpoint: Some(url("https://other.internal.example")),
            ..DeploymentPatch::default()
        },
        DeploymentPatch {
            params: Some(provider_params(&[("project", "q")])),
            ..DeploymentPatch::default()
        },
    ];
    for patch in changes {
        let failure = rig
            .models
            .update_deployment(&rig.root, old.id, next.version, patch)
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["params.provider.location"]);
    }
}

/// A service of a cluster has no public address to read a region from.
#[tokio::test]
async fn a_signed_provider_behind_a_cluster_service_needs_a_region() {
    let rig = Rig::of_the_server("models_needs_cluster").await;
    let group = rig.group(&rig.root, None, "cluster").await;
    let service: Endpoint = serde_json::from_value(json!({
        "kind": "k8s_service", "scheme": "http", "service_host": "speech.ml.svc.cluster.local",
        "port": 8080, "allowed_cidrs": ["10.0.0.0/8"],
    }))
    .unwrap();
    let draft = |params: &[(&str, &str)]| DeploymentDraft {
        endpoint: service.clone(),
        ..draft_of(group.id, "aws_polly", "neural", OWN, params)
    };
    let failure = rig
        .models
        .create_deployment(&rig.root, draft(&[]))
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["params.provider.region"]);
    rig.models
        .create_deployment(&rig.root, draft(&[("region", "eu-west-1")]))
        .await
        .unwrap();
}

/// The parameters every call of a Valkey deployment needs.
const VALKEY_PARAMS: &[(&str, &str)] = &[
    ("vector_store_id", "docs"),
    ("embedding_model", "text-embedding-3-small"),
];
const CACHE: &str = "rediss://cache.example.com:6379";

fn valkey(group: ModelGroupId, base: &str) -> DeploymentDraft {
    draft_of(group, "valkey", "docs", base, VALKEY_PARAMS)
}

fn reasons(failure: &AdminFailure) -> Vec<&str> {
    match failure {
        AdminFailure::Validation { fields } => fields.iter().map(|f| f.reason.as_str()).collect(),
        other => panic!("not a validation failure: {other:?}"),
    }
}

#[tokio::test]
async fn a_valkey_deployment_can_be_stored() {
    let rig = Rig::of_the_server("models_valkey").await;
    let global = rig.group(&rig.root, None, "cache").await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    let shared = rig
        .models
        .create_deployment(&rig.root, valkey(global.id, CACHE))
        .await
        .unwrap();
    rig.models
        .create_deployment(
            &rig.root,
            valkey(global.id, "redis://cache.example.com:6379"),
        )
        .await
        .unwrap();
    let own = rig
        .models
        .create_deployment(&rig.admin_a, valkey(private.id, CACHE))
        .await
        .unwrap();
    // The data plane loads them.
    let snapshot = rig.snapshot().await;
    assert!(
        snapshot
            .global
            .deployments
            .iter()
            .any(|d| d.id == shared.id)
    );
    assert!(
        snapshot.orgs[&rig.org_a]
            .deployments
            .iter()
            .any(|d| d.id == own.id)
    );
}

#[tokio::test]
async fn a_scheme_belongs_to_its_provider() {
    let rig = Rig::of_the_server("models_scheme").await;
    let group = rig.group(&rig.root, None, "schemes").await;
    for draft in [
        draft_of(group.id, "openai", "gpt-test", CACHE, &[]),
        draft_of(
            group.id,
            "openai",
            "gpt-test",
            "redis://cache.example.com",
            &[],
        ),
        valkey(group.id, "https://cache.example.com"),
        valkey(group.id, "http://cache.example.com"),
    ] {
        let failure = rig
            .models
            .create_deployment(&rig.root, draft)
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"], "{failure:?}");
    }
    // A scheme that no provider takes is answered with the schemes of this one.
    let failure = rig
        .models
        .create_deployment(
            &rig.root,
            draft_of(
                group.id,
                "openai",
                "gpt-test",
                "ftp://files.example.com",
                &[],
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(
        reasons(&failure),
        ["endpoint base_url must be redis(s) for valkey and http(s) for any other provider"]
    );
    let http = rig
        .models
        .create_deployment(&rig.root, deployment_draft(group.id, OWN))
        .await
        .unwrap();
    let cache = rig
        .models
        .create_deployment(&rig.root, valkey(group.id, CACHE))
        .await
        .unwrap();
    // A change of the address, or of the provider under an unchanged address.
    for (row, patch) in [
        (
            &http,
            DeploymentPatch {
                endpoint: Some(url(CACHE)),
                ..DeploymentPatch::default()
            },
        ),
        (
            &cache,
            DeploymentPatch {
                endpoint: Some(url("https://cache.example.com")),
                ..DeploymentPatch::default()
            },
        ),
        (
            &cache,
            DeploymentPatch {
                provider: Some("openai".to_owned()),
                ..DeploymentPatch::default()
            },
        ),
    ] {
        let failure = rig
            .models
            .update_deployment(&rig.root, row.id, row.version, patch)
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"], "{failure:?}");
    }
}

#[tokio::test]
async fn an_organization_cannot_name_an_internal_cache() {
    let rig = Rig::of_the_server("models_internal_cache").await;
    let private = rig.group(&rig.admin_a, Some(rig.org_a), "private").await;
    for refused in [
        "rediss://127.0.0.1",
        "redis://10.0.0.1",
        "rediss://localhost",
        "rediss://[::1]",
    ] {
        let failure = rig
            .models
            .create_deployment(&rig.admin_a, valkey(private.id, refused))
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"], "{refused}");
        assert_eq!(
            reasons(&failure),
            ["an organization deployment must not target an internal address or localhost"],
            "{refused}"
        );
    }
}

/// A Valkey deployment could once only be stored with an HTTP address, which no call reaches.
#[tokio::test]
async fn a_stored_valkey_deployment_over_https_can_still_be_repaired() {
    let rig = Rig::of_the_server("models_valkey_legacy").await;
    let group = rig.group(&rig.root, None, "legacy").await;
    let created = rig
        .models
        .create_deployment(&rig.root, valkey(group.id, CACHE))
        .await
        .unwrap();
    // Written past the service, which no longer takes such an address.
    let mut stored = created.clone();
    stored.endpoint = url("https://cache.example.com");
    let audit = AuditEntry {
        id: EventId::new(Ulid::new()),
        actor_kind: AuditActorKind::System,
        actor_id: "test".to_owned(),
        jwt_subject: None,
    };
    stored.version = PgModelAdminRepo::new(&rig.pools)
        .update_deployment(&audit, &stored, created.version, "deployment.update")
        .await
        .unwrap();

    let snapshot = rig.snapshot().await;
    assert!(
        snapshot
            .global
            .deployments
            .iter()
            .any(|d| d.id == stored.id && d.endpoint == stored.endpoint)
    );
    let listed = rig
        .models
        .list_deployments(&rig.root, Some(group.id), None, 10)
        .await
        .unwrap();
    assert_eq!(listed, std::slice::from_ref(&stored));
    let disabled = rig
        .models
        .set_enabled(&rig.root, stored.id, Some(stored.version), false)
        .await
        .unwrap();
    let weighted = rig
        .models
        .update_deployment(
            &rig.root,
            stored.id,
            disabled.version,
            DeploymentPatch {
                weight: Some(5),
                ..DeploymentPatch::default()
            },
        )
        .await
        .unwrap();
    // What reaches the call asks for an address the call can use.
    let failure = rig
        .models
        .update_deployment(
            &rig.root,
            stored.id,
            weighted.version,
            DeploymentPatch {
                upstream_model: Some("other".to_owned()),
                ..DeploymentPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(paths(&failure), ["endpoint"]);
    let repaired = rig
        .models
        .update_deployment(
            &rig.root,
            stored.id,
            weighted.version,
            DeploymentPatch {
                endpoint: Some(url(CACHE)),
                ..DeploymentPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(repaired.endpoint, url(CACHE));
}

#[tokio::test]
async fn a_cache_address_has_no_connection_test() {
    let rig = Rig::of_the_server("models_probe_cache").await;
    let group = rig.group(&rig.root, None, "cache").await;
    let saved = rig
        .models
        .create_deployment(&rig.root, valkey(group.id, CACHE))
        .await
        .unwrap();
    let draft = |address: &str| ProbeTarget::Draft {
        owner_org: None,
        provider: "valkey".to_owned(),
        endpoint: url(address),
        credential_secret: None,
    };
    for target in [
        draft(CACHE),
        draft("redis://cache.example.com"),
        ProbeTarget::Saved(saved.id),
    ] {
        let failure = rig
            .models
            .test_connection(&rig.root, target)
            .await
            .unwrap_err();
        assert_eq!(paths(&failure), ["endpoint"]);
        assert_eq!(
            reasons(&failure),
            ["the deployment has no address to check"]
        );
    }
}
