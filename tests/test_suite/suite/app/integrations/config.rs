//! What a destination may be configured with and the test send (design §8.19.5, §8.19.9, plan
//! D4, D5): inline secrets, external references, URL and host rules, audience, and a test send
//! whose summary cannot carry the destination's secrets or internals.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::integrations::{
    Audience, ConfigActor, ConfigValidator, ConnectionTester, IntegrationConfigError,
    IntegrationSecrets, SUMMARY_BODY_LIMIT, SecretOpenError, TestSendError, TestSendServices,
    TestVerdict,
};
use litellm_app::{SystemClock, UlidGen};
use litellm_domain::ids::{ApiKeyId, CredentialId, EventId, IntegrationId, OrgId, TeamId};
use litellm_domain::integrations::{
    EventBody, EventKind, IntegrationEvent, IntegrationKind, IntegrationScope, delivers_to,
};
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_integrations_core::schema::ManifestSchemas;
use litellm_infra_integrations_core::{DriverDeps, EgressConfig, EgressFactory};
use litellm_infra_integrations_sinks::generic_api::GenericApiDriver;
use litellm_ports::egress::{DriverRegistry, EgressProvider};
use litellm_ports::integration::{
    ConfigSchemas, ExportDriver, IntegrationDriver, IntegrationRecord, IntegrationRepo,
};
use litellm_test_suite::fake_destination::{
    Behavior, FakeDestination, FakeDestinationDriver, FakeRegistry,
};
use litellm_util::redaction::{DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH, SecretRedactor};
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use ulid::Ulid;

use super::delivery::{
    AllScopesAsGlobal, Env, NoSecrets, WIDE, key_scope, org_scope, setup, team_scope,
};
use crate::support::{bounded, capture_logs};

fn platform_factory() -> Arc<EgressFactory> {
    Arc::new(EgressFactory::new(
        Arc::new(HttpClients::new(HttpConfig::default()).unwrap()),
        EgressConfig {
            allow_private: vec!["127.0.0.0/8".parse().unwrap()],
            request_timeout: Duration::from_secs(10),
        },
    ))
}

fn validator(allowed_hosts: &[(IntegrationKind, &[&str])]) -> ConfigValidator {
    ConfigValidator::new(
        Arc::new(ManifestSchemas::load().unwrap()),
        platform_factory(),
        allowed_hosts
            .iter()
            .map(|(kind, hosts)| (*kind, hosts.iter().map(|h| (*h).to_owned()).collect()))
            .collect(),
    )
}

fn org_id() -> OrgId {
    OrgId::new(Ulid::new())
}

fn scopes_of(org: OrgId) -> [(&'static str, IntegrationScope); 4] {
    let team = TeamId::new(Ulid::new());
    [
        ("global", IntegrationScope::Global),
        ("org", IntegrationScope::Org(org)),
        ("team", IntegrationScope::Team { org, team }),
        (
            "key",
            IntegrationScope::Key {
                org,
                team,
                key: ApiKeyId::new(Ulid::new()),
            },
        ),
    ]
}

fn admin_of(scope: &IntegrationScope) -> ConfigActor {
    match scope {
        IntegrationScope::Global => ConfigActor::PlatformAdmin,
        IntegrationScope::Org(org)
        | IntegrationScope::Team { org, .. }
        | IntegrationScope::Key { org, .. } => ConfigActor::OrgAdmin(*org),
    }
}

fn check(
    v: &ConfigValidator,
    actor: ConfigActor,
    scope: &IntegrationScope,
    config: &Value,
) -> Result<litellm_app::integrations::ValidatedIntegration, IntegrationConfigError> {
    v.validate_integration(actor, scope, IntegrationKind::GenericApi, config, None)
}

const GOOD: &str = "https://hooks.example.com/ingest";

#[test]
fn inline_secret_keys_are_rejected() {
    let v = validator(&[]);
    let cases = [
        (json!({"endpoint": GOOD, "token": "abc"}), "token"),
        (json!({"endpoint": GOOD, "password": "abc"}), "password"),
        (
            json!({"endpoint": GOOD, "client_secret": "abc"}),
            "client_secret",
        ),
        (json!({"endpoint": GOOD, "x-api-key": "abc"}), "x-api-key"),
        (
            json!({"endpoint": GOOD, "headers": {"Authorization": "Bearer abc"}}),
            "headers.Authorization",
        ),
        (
            json!({"endpoint": GOOD, "sinks": [{"name": "a"}, {"api_key": "k"}]}),
            "sinks[1].api_key",
        ),
        (
            json!({"endpoint": GOOD, "auth": {"private_key": "-----BEGIN"}}),
            "auth.private_key",
        ),
    ];
    for (_, scope) in scopes_of(org_id()) {
        for (config, path) in &cases {
            assert_eq!(
                check(&v, ConfigActor::PlatformAdmin, &scope, config),
                Err(IntegrationConfigError::InlineSecret {
                    path: (*path).to_owned()
                }),
                "{scope:?} {config}"
            );
        }
    }
}

/// Accepts every configuration, so a test about references sees the reference rules only and
/// not the fields one kind's schema happens to declare.
struct AnySchema;

impl ConfigSchemas for AnySchema {
    fn check(&self, _kind: IntegrationKind, _config: &Value) -> Result<(), String> {
        Ok(())
    }

    fn schema(&self, _kind: IntegrationKind) -> Option<Value> {
        None
    }
}

#[test]
fn secret_ref_only_for_global_scope() {
    let v = ConfigValidator::new(Arc::new(AnySchema), platform_factory(), BTreeMap::new());
    let configs = [
        json!({"endpoint": GOOD, "headers": {"X-Hook-Id": "secret://env/WEBHOOK_SECRET"}}),
        json!({"endpoint": GOOD, "template": "  SECRET://env/WEBHOOK_SECRET"}),
        json!({"endpoint": GOOD, "signing": {"secret_ref": "secret://env/WEBHOOK_SECRET"}}),
        json!({"endpoint": GOOD, "event_kinds": ["usage", "secret://env/WEBHOOK_SECRET"]}),
    ];
    let org = org_id();
    for config in &configs {
        let global = check(
            &v,
            ConfigActor::PlatformAdmin,
            &IntegrationScope::Global,
            config,
        );
        assert!(global.is_ok(), "global {config}: {global:?}");
        for (name, scope) in scopes_of(org).into_iter().skip(1) {
            for actor in [ConfigActor::PlatformAdmin, admin_of(&scope)] {
                assert_eq!(
                    check(&v, actor, &scope, config),
                    Err(IntegrationConfigError::ReferenceNotAllowed),
                    "{name} {config}"
                );
            }
        }
    }
    let plain = json!({"endpoint": GOOD, "template": "plain text"});
    for (_, scope) in scopes_of(org_id()) {
        assert!(check(&v, ConfigActor::PlatformAdmin, &scope, &plain).is_ok());
    }
}

fn event_of(org: OrgId) -> IntegrationEvent {
    IntegrationEvent {
        schema_version: 1,
        seq: 1,
        event_id: EventId::new(Ulid::new()),
        kind: EventKind::Ops,
        org: Some(org),
        team: None,
        key: None,
        body: EventBody::Other(json!({})),
        content: None,
    }
}

#[test]
fn global_integration_needs_org_consent() {
    let v = validator(&[]);
    let (consenting, other) = (org_id(), org_id());
    let config = json!({"endpoint": GOOD});

    let global = check(
        &v,
        ConfigActor::PlatformAdmin,
        &IntegrationScope::Global,
        &config,
    )
    .unwrap();
    assert_eq!(global.audience, Audience::ConsentingOrgs);
    let consented = |org: OrgId| org == consenting;
    assert!(delivers_to(
        &global.scope,
        &event_of(consenting),
        &consented
    ));
    assert!(
        !delivers_to(&global.scope, &event_of(other), &consented),
        "an organization that did not consent never reaches a global destination"
    );

    for (name, scope) in scopes_of(consenting).into_iter().skip(1) {
        let validated = check(&v, admin_of(&scope), &scope, &config).unwrap();
        assert_eq!(validated.audience, Audience::OwnOrg(consenting), "{name}");
        assert!(
            !delivers_to(&validated.scope, &event_of(other), &|_| true),
            "{name} destination never receives another organization's events"
        );
    }
}

#[test]
fn an_org_admin_configures_only_inside_their_own_organization() {
    let v = validator(&[]);
    let (mine, theirs) = (org_id(), org_id());
    let config = json!({"endpoint": GOOD});
    for (name, scope) in scopes_of(theirs) {
        assert_eq!(
            check(&v, ConfigActor::OrgAdmin(mine), &scope, &config),
            Err(IntegrationConfigError::Forbidden),
            "{name}"
        );
    }
    assert_eq!(
        check(
            &v,
            ConfigActor::OrgAdmin(mine),
            &IntegrationScope::Global,
            &config
        ),
        Err(IntegrationConfigError::Forbidden)
    );
    for (name, scope) in scopes_of(mine).into_iter().skip(1) {
        assert!(
            check(&v, ConfigActor::OrgAdmin(mine), &scope, &config).is_ok(),
            "{name}"
        );
    }
}

#[test]
fn unknown_fields_and_missing_endpoints_are_refused() {
    let v = validator(&[]);
    let scope = IntegrationScope::Org(org_id());
    let actor = ConfigActor::PlatformAdmin;
    assert_eq!(
        check(&v, actor, &scope, &json!({"endpoint": GOOD, "surprise": 1})),
        Err(IntegrationConfigError::InvalidField {
            path: "surprise".to_owned()
        })
    );
    for config in [json!({}), json!({"endpoint": "not a url"})] {
        assert_eq!(
            check(&v, actor, &scope, &config),
            Err(IntegrationConfigError::EndpointMissing),
            "{config}"
        );
    }
    for config in [json!({"endpoint": 5}), json!({"endpoint": null})] {
        assert_eq!(
            check(&v, actor, &scope, &config),
            Err(IntegrationConfigError::InvalidField {
                path: "endpoint".to_owned()
            }),
            "{config}"
        );
    }
    assert_eq!(
        check(
            &v,
            actor,
            &scope,
            &json!({"endpoint": GOOD, "signing": {"surprise": 1}})
        ),
        Err(IntegrationConfigError::InvalidField {
            path: "signing.surprise".to_owned()
        })
    );
}

/// [协调方按推荐裁定 2026-12-08：ruling 214] (audit G5): a numeric field outside the range its
/// manifest schema gives is refused at the admin write naming the field, never clamped.
#[test]
fn numeric_fields_out_of_range_are_refused_at_the_admin_write() {
    let v = validator(&[]);
    let scope = IntegrationScope::Org(org_id());
    let cases = [
        ("s3_v2", json!({"put_concurrency": 201}), "put_concurrency"),
        ("langsmith", json!({"sampling_rate": 1.5}), "sampling_rate"),
        ("focus", json!({"backfill_days": 32}), "backfill_days"),
    ];
    for (id, config, path) in cases {
        let kind = IntegrationKind::resolve(id).unwrap();
        assert_eq!(
            v.validate_integration(ConfigActor::PlatformAdmin, &scope, kind, &config, None)
                .map(|_| ()),
            Err(IntegrationConfigError::InvalidField {
                path: path.to_owned()
            }),
            "{id}: {config}"
        );
    }
}

#[test]
fn endpoints_are_checked_like_a_delivery() {
    let hosts: &[(IntegrationKind, &[&str])] = &[(
        IntegrationKind::GenericApi,
        &["hooks.example.com", ".corp.example.net"],
    )];
    let v = validator(hosts);
    let org = IntegrationScope::Org(org_id());
    let credential = Some(CredentialId::new(Ulid::new()));
    let with = |scope: &IntegrationScope, endpoint: &str, credential| {
        v.validate_integration(
            ConfigActor::PlatformAdmin,
            scope,
            IntegrationKind::GenericApi,
            &json!({ "endpoint": endpoint }),
            credential,
        )
        .map(|_| ())
    };
    let refused = Err(IntegrationConfigError::UrlRefused);
    assert_eq!(with(&org, "https://hooks.example.com/x", None), Ok(()));
    assert_eq!(with(&org, "http://hooks.example.com/x", None), refused);
    assert_eq!(with(&org, "https://10.0.0.5/x", None), refused);
    assert_eq!(with(&org, "https://127.0.0.1/x", None), refused);
    assert_eq!(
        with(&org, "https://[::ffff:169.254.169.254]/x", None),
        refused
    );
    assert_eq!(
        with(&org, "https://metadata.google.internal/x", None),
        refused
    );
    assert_eq!(
        with(&org, "https://user:pw@hooks.example.com/x", None),
        refused
    );
    assert_eq!(with(&org, "https://hooks.example.com:8443/x", None), Ok(()));
    assert_eq!(
        with(&org, "https://hooks.example.com:8443/x", credential),
        refused
    );
    assert_eq!(
        with(&org, "https://hooks.example.com/x", credential),
        Ok(())
    );
    assert_eq!(
        with(&org, "https://anything.example.org/x", None),
        Ok(()),
        "the host list restricts global destinations only"
    );

    let global = IntegrationScope::Global;
    assert_eq!(with(&global, "https://hooks.example.com/x", None), Ok(()));
    assert_eq!(with(&global, "https://a.corp.example.net/x", None), Ok(()));
    assert_eq!(
        with(&global, "http://127.0.0.1:9/x", None),
        Err(IntegrationConfigError::HostNotAllowed)
    );
    assert_eq!(
        with(&global, "https://evil.example.org/x", None),
        Err(IntegrationConfigError::HostNotAllowed)
    );
    assert_eq!(
        with(&global, "https://corp.example.net/x", None),
        Err(IntegrationConfigError::HostNotAllowed),
        "a suffix entry names subdomains only"
    );
    assert_eq!(
        with(&global, "https://notcorp.example.net/x", None),
        Err(IntegrationConfigError::HostNotAllowed)
    );
    assert_eq!(with(&global, "http://169.254.169.254/x", None), refused);
    assert_eq!(
        with(&global, "https://hooks.example.com:8443/x", credential),
        refused
    );
    let open = validator(&[]);
    assert_eq!(
        open.validate_integration(
            ConfigActor::PlatformAdmin,
            &global,
            IntegrationKind::GenericApi,
            &json!({"endpoint": "http://127.0.0.1:9/x"}),
            None
        )
        .map(|_| ()),
        Ok(()),
        "a kind without an entry is limited by the platform networks only"
    );
}

struct TokenSecrets(&'static str);

impl IntegrationSecrets for TokenSecrets {
    fn authorize<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<(), SecretOpenError>> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(
        &'a self,
        _rec: &'a IntegrationRecord,
    ) -> BoxFuture<'a, Result<BTreeMap<String, SecretValue>, SecretOpenError>> {
        let secret = SecretValue::new(self.0);
        Box::pin(async move { Ok(BTreeMap::from([("token".to_owned(), secret)])) })
    }
}

/// The driver the gateway itself serves `generic_api` destinations with.
struct Shipped;

impl DriverRegistry for Shipped {
    fn integration(&self, kind: IntegrationKind) -> Option<Arc<dyn IntegrationDriver>> {
        (kind == IntegrationKind::GenericApi).then(|| {
            Arc::new(GenericApiDriver::new(&DriverDeps::default())) as Arc<dyn IntegrationDriver>
        })
    }

    fn export(&self, _kind: IntegrationKind) -> Option<Arc<dyn ExportDriver>> {
        None
    }
}

fn tester(
    env: &Env,
    secrets: Arc<dyn IntegrationSecrets>,
) -> ConnectionTester<litellm_infra_postgres::integrations::PgIntegrations> {
    tester_with(
        env,
        secrets,
        Arc::new(FakeRegistry::new(FakeDestinationDriver::new(WIDE))),
        env.egress.clone(),
    )
}

fn tester_with(
    env: &Env,
    secrets: Arc<dyn IntegrationSecrets>,
    drivers: Arc<dyn DriverRegistry>,
    egress: Arc<dyn EgressProvider>,
) -> ConnectionTester<litellm_infra_postgres::integrations::PgIntegrations> {
    ConnectionTester::new(
        env.repo(),
        TestSendServices {
            drivers,
            egress,
            secrets,
            clock: Arc::new(SystemClock),
            ids: Arc::new(UlidGen),
            redactor: SecretRedactor::new(DEFAULT_MINIMUM_CUSTOM_KEY_LENGTH).unwrap(),
        },
    )
}

/// The test send goes through the driver that serves the destination: what it reports is what the
/// destination answered, and the event is one the destination takes.
#[tokio::test]
async fn a_test_send_reaches_the_destination_and_reports_its_answer() {
    bounded(async {
        let env = setup("config_test_shipped").await;
        let fake = FakeDestination::start().await.unwrap();
        let id = env
            .add("dest", IntegrationScope::Global, &fake.endpoint())
            .await;
        let tester = tester_with(
            &env,
            Arc::new(NoSecrets),
            Arc::new(Shipped),
            env.egress.clone(),
        );

        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(
            (summary.verdict, summary.status),
            (TestVerdict::Delivered, Some(200))
        );
        let sent: Vec<Value> = serde_json::from_slice(&fake.received()[0].body).unwrap();
        assert_eq!(sent.len(), 1, "one event per test send");
        assert_eq!(sent[0]["kind"], "usage");
        assert_eq!(sent[0]["body"]["tags"], json!(["litellm-test"]));
        assert_eq!(sent[0]["body"]["cost"], "0", "{}", sent[0]["body"]);

        fake.set(Behavior::Status(500));
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(
            (summary.verdict, summary.status),
            (TestVerdict::Failed("retryable"), Some(500))
        );

        fake.set(Behavior::Ok);
        let mut rec = env.repo().by_id(id).await.unwrap().unwrap();
        rec.config = json!({ "endpoint": fake.endpoint(), "event_kinds": ["usage_failed"] });
        env.repo().update(&rec).await.unwrap();
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(summary.verdict, TestVerdict::Delivered);
        let sent: Vec<Value> = serde_json::from_slice(&fake.received()[2].body).unwrap();
        assert_eq!(sent[0]["kind"], "usage_failed");
        env.close().await;
    })
    .await;
}

/// A driver refuses an event of another organization, team or key than its destination's own, so
/// the test event names those of the scope.
#[tokio::test]
async fn a_test_send_names_the_scope_of_its_destination() {
    bounded(async {
        let env = setup("config_test_scope").await;
        let ids = env.tenant().await;
        let fake = FakeDestination::start().await.unwrap();
        let tester = tester_with(
            &env,
            Arc::new(NoSecrets),
            Arc::new(FakeRegistry::new(FakeDestinationDriver::new(WIDE))),
            Arc::new(AllScopesAsGlobal(env.egress.clone())),
        );
        let (org, team, key) = (
            json!(ids.org.to_string()),
            json!(ids.team.to_string()),
            json!(ids.key.to_string()),
        );
        for (index, (name, scope, expected)) in [
            ("org", org_scope(&ids), [&org, &Value::Null, &Value::Null]),
            ("team", team_scope(&ids), [&org, &team, &Value::Null]),
            ("key", key_scope(&ids), [&org, &team, &key]),
        ]
        .into_iter()
        .enumerate()
        {
            let id = env.add(name, scope, &fake.endpoint()).await;
            let summary = tester.test_connection(id).await.unwrap();
            assert_eq!(summary.verdict, TestVerdict::Delivered, "{name}");
            let sent: Vec<Value> = serde_json::from_slice(&fake.received()[index].body).unwrap();
            for (field, expected) in ["org", "team", "key"].into_iter().zip(expected) {
                assert_eq!(&sent[0][field], expected, "{name}: {field}");
                if !expected.is_null() {
                    assert_eq!(&sent[0]["body"][field], expected, "{name}: body.{field}");
                }
            }
        }
        env.close().await;
    })
    .await;
}

/// A driver that has nothing to send to the destination did not reach it.
#[tokio::test]
async fn a_test_send_that_sends_nothing_is_not_a_success() {
    bounded(async {
        let env = setup("config_test_nothing").await;
        let fake = FakeDestination::start().await.unwrap();
        let id = env
            .add("dest", IntegrationScope::Global, &fake.endpoint())
            .await;
        let mut rec = env.repo().by_id(id).await.unwrap().unwrap();
        rec.event_kinds = vec![EventKind::AdminAudit];
        env.repo().update(&rec).await.unwrap();

        let tester = tester_with(
            &env,
            Arc::new(NoSecrets),
            Arc::new(Shipped),
            env.egress.clone(),
        );
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(
            (summary.verdict, summary.status, summary.body.as_str()),
            (TestVerdict::Failed("nothing_sent"), None, "")
        );
        assert!(fake.received().is_empty());
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn test_endpoint_response_is_redacted() {
    bounded(async {
        let env = setup("config_test_redacted").await;
        let fake = FakeDestination::start().await.unwrap();
        let id = env
            .add("dest", IntegrationScope::Global, &fake.endpoint())
            .await;
        let tester = tester(&env, Arc::new(NoSecrets));

        let echoed =
            "rejected AKIAIOSFODNN7EXAMPLE while calling 10.1.2.3:5432 from /etc/app/secret.toml";
        fake.set(Behavior::Reply(401, echoed.as_bytes().to_vec()));
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(
            summary.verdict,
            TestVerdict::Failed("destination_unauthorized")
        );
        assert_eq!(summary.status, Some(401));
        for leaked in ["AKIAIOSFODNN7EXAMPLE", "10.1.2.3", "/etc/app"] {
            assert!(
                !summary.body.contains(leaked),
                "{leaked} leaked: {}",
                summary.body
            );
        }
        assert!(summary.body.contains("REDACTED"));

        let wide = "é".repeat(600);
        fake.set(Behavior::Reply(200, wide.into_bytes()));
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!(summary.verdict, TestVerdict::Delivered);
        assert_eq!(summary.status, Some(200));
        assert_eq!(
            summary.body.len(),
            SUMMARY_BODY_LIMIT,
            "cut at the limit on a character boundary"
        );
        assert!(summary.elapsed < Duration::from_secs(30));

        fake.set(Behavior::Reply(200, Vec::new()));
        let summary = tester.test_connection(id).await.unwrap();
        assert_eq!((summary.status, summary.body.as_str()), (Some(200), ""));
        assert_eq!(
            fake.received().len(),
            3,
            "one synthetic event per test send"
        );
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn debug_and_logs_never_carry_destination_secrets() {
    bounded(async {
        const TOKEN: &str = "tok-s3cr3t-77aa11bb22cc";
        let (logs, _guard) = capture_logs();
        let env = setup("config_test_secrets").await;
        let fake = FakeDestination::start().await.unwrap();
        let id = env
            .add("dest", IntegrationScope::Global, &fake.endpoint())
            .await;
        let tester = tester(&env, Arc::new(TokenSecrets(TOKEN)));
        fake.set(Behavior::Reply(
            401,
            format!("bad credentials for Bearer {TOKEN}").into_bytes(),
        ));

        let summary = tester.test_connection(id).await.unwrap();

        assert_eq!(
            fake.received()[0].headers["authorization"],
            format!("Bearer {TOKEN}"),
            "the driver did use the secret"
        );
        assert_eq!(
            summary.verdict,
            TestVerdict::Failed("destination_unauthorized")
        );
        let shown = format!("{summary:?} {}", summary.body);
        assert!(!shown.contains(TOKEN), "{shown}");
        assert!(!logs.text().contains(TOKEN), "{}", logs.text());

        let missing = tester
            .test_connection(IntegrationId::new(Ulid::new()))
            .await;
        assert_eq!(missing, Err(TestSendError::NotFound));
        let error = missing.unwrap_err();
        assert!(!format!("{error:?} {error}").contains(TOKEN));
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn test_send_applies_the_egress_policy() {
    bounded(async {
        let env = setup("config_test_gates").await;
        let ids = env.tenant().await;
        let fake = FakeDestination::start().await.unwrap();
        let platform = env
            .add("platform", IntegrationScope::Global, &fake.endpoint())
            .await;
        let tenant = env.add("tenant", org_scope(&ids), &fake.endpoint()).await;
        let tester = tester(&env, Arc::new(NoSecrets));

        assert_eq!(
            tester.test_connection(platform).await.unwrap().verdict,
            TestVerdict::Delivered
        );
        assert_eq!(
            tester.test_connection(tenant).await,
            Err(TestSendError::DestinationRefused)
        );
        assert_eq!(
            fake.received().len(),
            1,
            "only the platform destination was contacted"
        );
        env.close().await;
    })
    .await;
}
