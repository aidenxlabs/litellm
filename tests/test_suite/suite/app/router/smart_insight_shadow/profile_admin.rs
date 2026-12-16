//! The management rules of router profiles (design §8.24.1, §8.11.4) over an in-memory profile
//! store: the labels a profile must carry, how a store failure is answered, who is refused and
//! how, and the license gate failing while it records a narrowed write.

use std::sync::Arc;

use jiff::Timestamp;
use litellm_app::UlidGen;
use litellm_app::admin::failure::AdminFailure;
use litellm_app::license::{Gate, GateCounters, LicenseHandle};
use litellm_app::router::smart::admin::{Created, ProfilePatch, ProfileSpec, RouterProfileAdmin};
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::ids::{LicenseId, OrgId, RouterProfileId};
use litellm_domain::license::limits::Limits;
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_ports::idempotency::IdempotencyKey;
use litellm_ports::jobs::LeaderLease;
use litellm_ports::license::{
    ClockReading, FeatureAlert, GatedWrite, LicenseImport, LicenseInputs, LicenseRepo,
    LicenseRepoError, NewLicenseRow, NewSrlRow, RecordOutcome, SrlImport, StateRecord, UsageDrift,
};
use litellm_ports::router_profiles::RouterProfileStoreError;
use litellm_ports::tenancy::AuditEntry;
use serde_json::json;
use ulid::Ulid;

use super::support::{
    Profiles, complexity_config, complexity_json, member, org_admin, platform_admin, profile_row,
};
use crate::support::bounded;

/// A license store whose every read and write fails: the cases here never pass the gate's
/// audit, and the one that reaches it pins how its failure is answered.
struct RefusingLicense;

fn refused<T>() -> Result<T, LicenseRepoError> {
    Err(LicenseRepoError::Persistence(
        "license store down".to_owned(),
    ))
}

impl LicenseRepo for RefusingLicense {
    async fn load_inputs(&self) -> Result<LicenseInputs, LicenseRepoError> {
        refused()
    }

    async fn import_license(
        &self,
        _: &AuditEntry,
        _: Option<&IdempotencyKey>,
        _: &NewLicenseRow,
    ) -> Result<LicenseImport, LicenseRepoError> {
        refused()
    }

    async fn remove_license(&self, _: &AuditEntry, _: LicenseId) -> Result<(), LicenseRepoError> {
        refused()
    }

    async fn import_srl(
        &self,
        _: &AuditEntry,
        _: Option<&IdempotencyKey>,
        _: &NewSrlRow,
    ) -> Result<SrlImport, LicenseRepoError> {
        refused()
    }

    async fn record_rejection(
        &self,
        _: &AuditEntry,
        _: &str,
        _: [u8; 32],
    ) -> Result<(), LicenseRepoError> {
        refused()
    }

    async fn record_gated_write(
        &self,
        _: &AuditEntry,
        _: &GatedWrite,
    ) -> Result<(), LicenseRepoError> {
        refused()
    }

    async fn record_feature_alert(&self, _: &FeatureAlert) -> Result<(), LicenseRepoError> {
        refused()
    }

    async fn clock_reading(&self) -> Result<ClockReading, LicenseRepoError> {
        refused()
    }

    async fn tick_clock(&self, _: &LeaderLease) -> Result<ClockReading, LicenseRepoError> {
        refused()
    }

    async fn startup_high_water(&self) -> Result<Timestamp, LicenseRepoError> {
        refused()
    }

    async fn record_state(
        &self,
        _: &LeaderLease,
        _: &StateRecord,
    ) -> Result<RecordOutcome, LicenseRepoError> {
        refused()
    }

    async fn clear_over_limit(
        &self,
        _: &LeaderLease,
        _: &Limits,
    ) -> Result<bool, LicenseRepoError> {
        refused()
    }

    async fn reconcile_usage(&self, _: &LeaderLease) -> Result<Vec<UsageDrift>, LicenseRepoError> {
        refused()
    }
}

type Admin = RouterProfileAdmin<Profiles, UlidGen, RefusingLicense>;

fn admin(profiles: &Profiles) -> Admin {
    profiles.usable("fast", ModelGroupKind::Exact);
    profiles.usable("strong", ModelGroupKind::Exact);
    RouterProfileAdmin::new(
        profiles.clone(),
        UlidGen,
        Gate::new(
            LicenseHandle::new().0,
            RefusingLicense,
            UlidGen,
            Arc::new(GateCounters::default()),
        ),
    )
}

fn spec(org: Option<OrgId>, name: &str, tags: Vec<String>) -> ProfileSpec {
    ProfileSpec {
        org,
        name: name.to_owned(),
        kind: RouterKind::Complexity,
        config: complexity_json(json!({})),
        default_target: None,
        tags,
    }
}

fn field_of(failure: Result<Created, AdminFailure>) -> (String, String) {
    match failure {
        Err(AdminFailure::Validation { fields }) => {
            (fields[0].path.clone(), fields[0].reason.clone())
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_profile_name_or_tag_outside_its_bounds_is_a_field_error() {
    bounded(async {
        let admin = admin(&Profiles::default());
        let root = platform_admin();

        let blank = admin
            .create(&root, "k1", spec(None, "  ", Vec::new()))
            .await;
        let many = admin
            .create(&root, "k2", spec(None, "ok", vec!["t".to_owned(); 33]))
            .await;
        let blank_tag = admin
            .create(
                &root,
                "k3",
                spec(None, "ok", vec!["fine".to_owned(), " ".to_owned()]),
            )
            .await;

        assert_eq!(
            field_of(blank),
            ("name".to_owned(), "must be 1 to 128 characters".to_owned())
        );
        assert_eq!(
            field_of(many),
            ("tags".to_owned(), "may hold at most 32 tags".to_owned())
        );
        assert_eq!(
            field_of(blank_tag),
            (
                "tags[1]".to_owned(),
                "must be 1 to 64 characters".to_owned()
            )
        );
    })
    .await;
}

#[tokio::test]
async fn a_create_answers_a_taken_name_as_conflict_a_reused_key_as_mismatch_and_a_failed_store() {
    bounded(async {
        let profiles = Profiles::default();
        let admin = admin(&profiles);
        let root = platform_admin();

        let created = admin
            .create(&root, "k1", spec(None, "auto", Vec::new()))
            .await;
        assert!(matches!(created, Ok(Created::New(_))), "{created:?}");

        profiles.answer_mismatch();
        assert_eq!(
            admin
                .create(&root, "k2", spec(None, "auto-2", Vec::new()))
                .await,
            Err(AdminFailure::IdempotencyMismatch)
        );
        profiles.fail("create", RouterProfileStoreError::Duplicate);
        assert_eq!(
            admin
                .create(&root, "k3", spec(None, "auto", Vec::new()))
                .await,
            Err(AdminFailure::Conflict)
        );
        profiles.fail("create", RouterProfileStoreError::Db("down".to_owned()));
        assert_eq!(
            admin
                .create(&root, "k4", spec(None, "auto", Vec::new()))
                .await,
            Err(AdminFailure::Persistence)
        );
        profiles.fail(
            "usable_groups",
            RouterProfileStoreError::Corrupt("bad".to_owned()),
        );
        assert_eq!(
            admin
                .create(&root, "k5", spec(None, "auto", Vec::new()))
                .await,
            Err(AdminFailure::Persistence),
            "groups that cannot be read fail the check"
        );
    })
    .await;
}

#[tokio::test]
async fn a_write_to_a_missing_profile_is_not_found_for_a_platform_admin_and_forbidden_otherwise() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let other = profile_row(
            Some(OrgId::new(Ulid::new())),
            "theirs",
            complexity_config(json!({})),
        );
        let other_id = other.id;
        let profiles = Profiles::with(vec![other]);
        let admin = admin(&profiles);
        let missing = RouterProfileId::new(Ulid::new());

        assert_eq!(
            admin.delete(&platform_admin(), missing, None).await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(
            admin.delete(&org_admin(org), missing, None).await,
            Err(AdminFailure::Forbidden)
        );
        assert_eq!(
            admin.delete(&org_admin(org), other_id, None).await,
            Err(AdminFailure::Forbidden),
            "another organization's profile is refused alike"
        );
        profiles.fail("get", RouterProfileStoreError::Db("down".to_owned()));
        assert_eq!(
            admin.delete(&platform_admin(), other_id, None).await,
            Err(AdminFailure::Persistence)
        );
    })
    .await;
}

#[tokio::test]
async fn a_read_shows_a_visible_profile_and_hides_one_out_of_sight() {
    bounded(async {
        let org = OrgId::new(Ulid::new());
        let row = profile_row(Some(org), "mine", complexity_config(json!({})));
        let id = row.id;
        let admin = admin(&Profiles::with(vec![row.clone()]));

        assert_eq!(admin.get(&org_admin(org), id).await, Ok(row));
        assert_eq!(
            admin.get(&org_admin(OrgId::new(Ulid::new())), id).await,
            Err(AdminFailure::NotFound)
        );
        assert_eq!(
            admin.list(&member(), None, 10).await,
            Err(AdminFailure::Forbidden)
        );
    })
    .await;
}

#[tokio::test]
async fn an_update_the_store_finds_changed_is_a_version_conflict() {
    bounded(async {
        let row = profile_row(None, "auto", complexity_config(json!({})));
        let id = row.id;
        let profiles = Profiles::with(vec![row]);
        let admin = admin(&profiles);
        profiles.fail("update", RouterProfileStoreError::Conflict);

        let renamed = ProfilePatch {
            name: Some("renamed".to_owned()),
            ..ProfilePatch::default()
        };
        assert_eq!(
            admin.update(&platform_admin(), id, 1, renamed).await,
            Err(AdminFailure::VersionConflict)
        );
        assert_eq!(profiles.rows()[0].draft.name, "auto");
    })
    .await;
}

#[tokio::test]
async fn a_narrowing_update_whose_license_audit_cannot_be_written_is_a_storage_failure() {
    bounded(async {
        let two = complexity_config(json!({
            "classifier_type": "heuristic_v2",
            "capability_classifier_config": {
                "efficient_tier": "SIMPLE", "capable_tier": "COMPLEX", "base_threshold": 0.5
            }
        }));
        assert_eq!(two.licensed_capabilities().len(), 2);
        let row = profile_row(None, "auto", two);
        let id = row.id;
        let profiles = Profiles::with(vec![row]);
        let admin = admin(&profiles);

        let narrowed = ProfilePatch {
            config: Some(complexity_json(json!({"classifier_type": "heuristic_v2"}))),
            ..ProfilePatch::default()
        };

        assert_eq!(
            admin.update(&platform_admin(), id, 1, narrowed).await,
            Err(AdminFailure::Persistence)
        );
        assert_eq!(profiles.rows()[0].version, 1, "nothing was written");
    })
    .await;
}
