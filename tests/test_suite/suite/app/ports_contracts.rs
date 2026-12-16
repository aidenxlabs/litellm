//! The contracts the ports crate states beside its traits and records: a `Debug` rendering never
//! carries a secret, a sealed or user-supplied body, or a cookie token; persisted names round trip
//! and an unknown one is refused; a default trait method refuses what an implementation does not
//! serve; an error mapped from a failed store keeps its class and drops its detail.

use std::net::{IpAddr, Ipv4Addr};

use bytes::Bytes;
use litellm_domain::identity::login::UserStatus;
use litellm_domain::ids::{
    AgentId, ApiKeyId, EndUserId, IdentityProviderId, McpServerId, McpStdioSpecId, OrgId,
    PassthroughEndpointId, ProjectId, ScimTokenId, TeamId, UserId,
};
use litellm_domain::integrations::DeliveryError;
use litellm_domain::license::feature::FeatureId;
use litellm_domain::mcp::session::SessionId;
use litellm_domain::passthrough::headers::UpstreamHeaders;
use litellm_domain::passthrough::route::HttpMethod;
use litellm_ports::alerting::{DbFailureClass, EmailError};
use litellm_ports::catalog::CatalogStoreError;
use litellm_ports::config::{ConfigNotification, NotificationError, SnapshotError};
use litellm_ports::egress::EgressError;
use litellm_ports::event_payloads::{PayloadRef, SealedPayload, StoredPayload};
use litellm_ports::identity::{LocalCredential, NewScimToken, ScimTokenRow};
use litellm_ports::keys::KeyError;
use litellm_ports::license::{LicenseImport, SrlImport};
use litellm_ports::mcp::{
    CredentialSource, InstanceMsg, SigningKeyState, StdioLaunch, SubjectToken, UserOAuthError,
};
use litellm_ports::mcp_catalog::SubjectRef;
use litellm_ports::mcp_server_ops::{HealthErrorClass, HealthStatus};
use litellm_ports::media::{Staged, StagedFile};
use litellm_ports::passthrough::{
    CredentialRefusal, SocketMessage, SocketRequest, UpstreamRequest, UpstreamResponse,
    UpstreamScope,
};
use litellm_ports::plugin::{PluginError, VendorCall};
use litellm_ports::request_log::RequestGrouping;
use litellm_ports::sandbox::{Purpose, SealedEnvelope, SpecRef};
use litellm_ports::secrets::{SecretError, SecretWriteError, SubkeyPurpose};
use litellm_ports::semantic_cache::{EntryId, Hit};
use litellm_ports::session::{DialRequest, HelperReply};
use litellm_ports::session_summary::{
    NoSessionFallback, SessionKey, SessionOwner, SessionSummaryFallback,
};
use litellm_ports::sessions::{SessionHash, SessionRecord};
use litellm_ports::spec_attestation::SpecTrust;
use litellm_ports::tenancy::TenancyError;
use litellm_ports::tokenizer::{Tokenizer, TokenizerError};
use litellm_ports::upload::FileBody;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;

/// A value no `Debug` rendering below may contain.
const SECRET: &str = "s3cr3t-never-printed";
/// User content no `Debug` rendering below may contain.
const CONTENT: &str = "user-content-never-printed";

fn at(seconds: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(seconds).unwrap()
}

fn assert_hidden(rendered: &str) {
    assert!(!rendered.contains(SECRET), "{rendered}");
    assert!(!rendered.contains(CONTENT), "{rendered}");
}

fn injected_headers() -> UpstreamHeaders {
    UpstreamHeaders {
        forwarded: vec![("x-trace".to_owned(), CONTENT.to_owned())],
        injected: vec![("authorization".to_owned(), SecretValue::new(SECRET))],
    }
}

#[test]
fn a_session_and_its_hash_print_without_the_token_hash_the_csrf_hash_or_the_address() {
    let hash = SessionHash([0xab; 32]);
    assert_eq!(format!("{hash:?}"), "SessionHash(..)");
    let record = SessionRecord {
        user_id: UserId::new(Ulid::new()),
        provider_id: Some(IdentityProviderId::new(Ulid::new())),
        session_epoch: 7,
        created_at: at(1_700_000_000),
        last_seen_at: at(1_700_000_100),
        absolute_expires_at: at(1_700_086_400),
        csrf_sha256: [0xcd; 32],
        client_ip: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)),
        sso_verified_email: Some("person@example.invalid".to_owned()),
    };
    let rendered = format!("{record:?}");
    assert!(rendered.contains("user_id"), "{rendered}");
    assert!(rendered.contains("session_epoch: 7"), "{rendered}");
    for hidden in ["203.0.113.9", "person@example.invalid", "csrf", "client_ip"] {
        assert!(!rendered.contains(hidden), "{hidden} in {rendered}");
    }
    assert!(rendered.ends_with(".. }"), "{rendered}");
}

/// A tokenizer that only counts, as the contract allows: it exposes no token ids.
struct CountOnly;

impl Tokenizer for CountOnly {
    fn count(&self, text: &str) -> Result<u64, TokenizerError> {
        Ok(u64::try_from(text.split_whitespace().count()).unwrap())
    }

    fn name(&self) -> &'static str {
        "count_only"
    }
}

#[test]
fn a_tokenizer_that_only_counts_refuses_to_encode_and_to_decode() {
    let tokenizer = CountOnly;
    assert_eq!(tokenizer.count("two words"), Ok(2));
    assert_eq!(
        tokenizer.encode("two words"),
        Err(TokenizerError::Unsupported)
    );
    assert_eq!(tokenizer.decode(&[1, 2]), Err(TokenizerError::Unsupported));
}

#[test]
fn a_sealed_or_stored_payload_prints_its_size_never_its_bytes() {
    let team = TeamId::new(Ulid::new());
    let sealed = SealedPayload {
        payload_ref: PayloadRef::new(Ulid::new()),
        team,
        sealed: CONTENT.as_bytes().to_vec(),
        redaction_version: 3,
        expires_at: at(1_800_000_000),
    };
    let rendered = format!("{sealed:?}");
    assert_hidden(&rendered);
    assert!(
        rendered.contains(&format!("sealed_bytes: {}", CONTENT.len())),
        "{rendered}"
    );
    assert!(rendered.contains("team"), "{rendered}");
    let stored = StoredPayload {
        sealed: CONTENT.as_bytes().to_vec(),
        redaction_version: 3,
        expires_at: at(1_800_000_000),
    };
    let rendered = format!("{stored:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("redaction_version: 3"), "{rendered}");
}

#[test]
fn a_passthrough_exchange_prints_the_host_and_header_names_never_values_bodies_or_query_credentials()
 {
    let endpoint = PassthroughEndpointId::new(Ulid::new());
    let request = UpstreamRequest {
        method: HttpMethod::Post,
        url: Url::parse(&format!("https://upstream.example/v1/x?token={SECRET}")).unwrap(),
        headers: injected_headers(),
        credential_query: Some(("token".to_owned(), SecretValue::new(SECRET))),
        body: Bytes::from_static(CONTENT.as_bytes()),
        scope: UpstreamScope::Org,
        bind_origin: true,
        endpoint,
    };
    let rendered = format!("{request:?}");
    assert_hidden(&rendered);
    for shown in [
        "upstream.example",
        "authorization",
        "x-trace",
        "Org",
        "Post",
    ] {
        assert!(rendered.contains(shown), "{shown} missing from {rendered}");
    }

    let response = UpstreamResponse {
        status: 418,
        headers: vec![("set-cookie".to_owned(), SECRET.to_owned())],
        body: Box::pin(futures_util::stream::empty()),
    };
    let rendered = format!("{response:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("418"), "{rendered}");

    let socket = SocketRequest {
        url: Url::parse(&format!("wss://socket.example/rt?key={SECRET}")).unwrap(),
        headers: injected_headers(),
        credential_query: Some(("key".to_owned(), SecretValue::new(SECRET))),
        scope: UpstreamScope::Global,
        endpoint,
        max_message_bytes: 1 << 20,
    };
    let rendered = format!("{socket:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("socket.example"), "{rendered}");
    assert!(rendered.contains("Global"), "{rendered}");
}

#[test]
fn a_socket_message_prints_its_kind_and_length_and_knows_when_it_is_empty() {
    let text = SocketMessage::Text(CONTENT.to_owned());
    let binary = SocketMessage::Binary(Bytes::from_static(CONTENT.as_bytes()));
    for (message, kind) in [(&text, "Text"), (&binary, "Binary")] {
        let rendered = format!("{message:?}");
        assert_hidden(&rendered);
        assert!(rendered.starts_with(kind), "{rendered}");
        assert!(
            rendered.contains(&format!("len: {}", CONTENT.len())),
            "{rendered}"
        );
        assert!(!message.is_empty());
    }
    assert!(SocketMessage::Text(String::new()).is_empty());
    assert!(SocketMessage::Binary(Bytes::new()).is_empty());
}

#[test]
fn a_failed_credential_exchange_is_unusable_and_a_failed_plugin_dependency_unavailable() {
    let cause = format!("token endpoint said {SECRET}");
    assert_eq!(
        CredentialRefusal::unusable(&cause),
        CredentialRefusal::Unusable
    );
    assert!(
        !CredentialRefusal::unusable(&cause)
            .to_string()
            .contains(SECRET)
    );
    assert_eq!(PluginError::from_cause(&cause), PluginError::Unavailable);
    assert_eq!(EmailError::from_cause(&cause), EmailError::Retryable);
    assert_eq!(
        UserOAuthError::from_cause(&cause),
        UserOAuthError::Unavailable
    );
}

#[test]
fn a_vendor_counts_as_called_once_it_was_asked() {
    assert!(!VendorCall::NotCalled.called());
    assert!(VendorCall::Completed.called());
    assert!(VendorCall::Failed.called());
}

#[test]
fn every_permission_subject_round_trips_through_its_kind_and_id() {
    let subjects = [
        SubjectRef::Org(OrgId::new(Ulid::new())),
        SubjectRef::Team(TeamId::new(Ulid::new())),
        SubjectRef::Project(ProjectId::new(Ulid::new())),
        SubjectRef::Key(ApiKeyId::new(Ulid::new())),
        SubjectRef::User(UserId::new(Ulid::new())),
        SubjectRef::EndUser(EndUserId::new(Ulid::new())),
        SubjectRef::Agent(AgentId::new(Ulid::new())),
    ];
    for subject in subjects {
        assert_eq!(
            SubjectRef::parse(subject.kind(), &subject.id()),
            Some(subject),
            "{subject:?}"
        );
        assert_eq!(SubjectRef::parse(subject.kind(), "not-a-ulid"), None);
    }
    let id = Ulid::new().to_string();
    assert_eq!(SubjectRef::parse("service_account", &id), None);
}

#[test]
fn stored_names_round_trip_and_an_unknown_name_is_refused() {
    for status in [
        HealthStatus::Healthy,
        HealthStatus::Reachable,
        HealthStatus::Unhealthy,
        HealthStatus::Unknown,
    ] {
        assert_eq!(HealthStatus::from_name(status.name()), Some(status));
    }
    assert_eq!(HealthStatus::from_name("degraded"), None);
    for class in [
        HealthErrorClass::Timeout,
        HealthErrorClass::Unreachable,
        HealthErrorClass::UpstreamError,
        HealthErrorClass::AuthRequired,
        HealthErrorClass::Internal,
    ] {
        assert_eq!(HealthErrorClass::from_name(class.name()), Some(class));
    }
    assert_eq!(HealthErrorClass::from_name("teapot"), None);
    for outcome in [SrlImport::Imported, SrlImport::AlreadyImported] {
        assert_eq!(SrlImport::from_name(outcome.name()), Some(outcome));
    }
    assert_eq!(SrlImport::from_name("inserted"), None);
    for outcome in [LicenseImport::Inserted, LicenseImport::Restored] {
        assert_eq!(LicenseImport::from_name(outcome.name()), Some(outcome));
    }
    assert_eq!(LicenseImport::from_name("imported"), None);
    for state in [SigningKeyState::Next, SigningKeyState::Retired] {
        assert_eq!(SigningKeyState::parse(state.name()), Some(state));
    }
    assert_eq!(SigningKeyState::parse("current"), None);
}

#[test]
fn closed_label_sets_spell_every_member() {
    assert_eq!(SpecTrust::Builtin.name(), "builtin");
    assert_eq!(SpecTrust::Unverified.name(), "unverified");
    assert_eq!(SpecTrust::Attested.name(), "attested");
    assert_eq!(Purpose::CodeExec.name(), "code_exec");
    assert_eq!(Purpose::Harness.name(), "harness");
    assert_eq!(RequestGrouping::None.column(), "");
    assert_eq!(RequestGrouping::RouteFamily.column(), "route_family");
    assert_eq!(RequestGrouping::Status.column(), "status");
    assert_eq!(DbFailureClass::Connection.name(), "connection");
    assert_eq!(DbFailureClass::Timeout.name(), "timeout");
    assert_eq!(DbFailureClass::Serialization.name(), "serialization");
    assert_eq!(
        SubkeyPurpose::StdioFingerprint.name(),
        "stdio_env_fingerprint"
    );
    assert_eq!(SecretWriteError::Denied.class(), "denied");
    assert_eq!(SecretWriteError::InvalidTarget.class(), "invalid_target");
    assert_eq!(SecretWriteError::Unavailable.class(), "unavailable");
    assert_eq!(SecretWriteError::Rejected.class(), "rejected");
    let org = OrgId::new(Ulid::new());
    assert_eq!(CredentialSource::Org(org).name(), "org");
    assert_eq!(CredentialSource::Platform.name(), "platform");
}

#[test]
fn a_tenancy_failure_keeps_its_class_as_a_key_failure() {
    assert!(matches!(
        KeyError::from(TenancyError::Persistence("disk".to_owned())),
        KeyError::Persistence(why) if why == "disk"
    ));
    assert!(matches!(
        KeyError::from(TenancyError::LicenseRequired {
            feature: FeatureId::Scim
        }),
        KeyError::LicenseRequired {
            feature: FeatureId::Scim
        }
    ));
    assert!(matches!(
        KeyError::from(TenancyError::IdempotencyMismatch),
        KeyError::IdempotencyMismatch
    ));
    assert!(matches!(
        KeyError::from(TenancyError::Conflict("name".to_owned())),
        KeyError::Persistence(why) if why.contains("conflict")
    ));
}

#[test]
fn transport_trouble_is_retried_and_a_refused_destination_is_permanent() {
    for error in [
        EgressError::Connect,
        EgressError::Timeout,
        EgressError::TooLarge,
    ] {
        assert_eq!(
            error.delivery_error(),
            DeliveryError::Retryable { retry_after: None },
            "{error:?}"
        );
    }
    for error in [EgressError::Policy, EgressError::Tls] {
        assert_eq!(
            error.delivery_error(),
            DeliveryError::PermanentBatch {
                reason: "destination_refused"
            },
            "{error:?}"
        );
    }
}

#[test]
fn opaque_carriers_print_without_their_contents() {
    let (_sink, body) = FileBody::channel();
    assert_eq!(format!("{body:?}"), "FileBody { .. }");
    let envelope = SealedEnvelope(SECRET.as_bytes().to_vec());
    assert_eq!(format!("{envelope:?}"), "SealedEnvelope(..)");
    let hit = Hit {
        id: EntryId([7; 16]),
        score: 0.5,
        payload: Bytes::from_static(CONTENT.as_bytes()),
    };
    let rendered = format!("{hit:?}");
    assert_hidden(&rendered);
    assert!(
        rendered.contains(&format!("payload_bytes: {}", CONTENT.len())),
        "{rendered}"
    );
    let reply = HelperReply {
        status: 200,
        content_type: "application/json".to_owned(),
        body: Bytes::from_static(SECRET.as_bytes()),
    };
    let rendered = format!("{reply:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("application/json"), "{rendered}");
    let dial = DialRequest {
        url: Url::parse(&format!("wss://realtime.example/v1?key={SECRET}")).unwrap(),
        headers: injected_headers(),
        credential_query: Some(("key".to_owned(), SecretValue::new(SECRET))),
        scope: UpstreamScope::Global,
        max_message_bytes: 1 << 16,
    };
    let rendered = format!("{dial:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("realtime.example"), "{rendered}");
}

#[tokio::test]
async fn a_session_key_keeps_its_owner_and_without_a_request_log_nothing_is_rebuilt() {
    let owner = SessionOwner::Key(ApiKeyId::new(Ulid::new()));
    let key = SessionKey::new(TeamId::new(Ulid::new()), owner, "session-1").unwrap();
    assert_eq!(key.owner(), owner);
    assert!(NoSessionFallback.rebuild(&key).await.is_none());
}

#[test]
fn a_secret_error_names_an_unconfigured_backend_and_redacts_every_detail() {
    assert_eq!(
        format!("{:?}", SecretError::BackendNotConfigured("vault")),
        "BackendNotConfigured(\"vault\")"
    );
    for error in [
        SecretError::Malformed(SECRET.to_owned()),
        SecretError::Integrity(SECRET.to_owned()),
        SecretError::Transport(SECRET.to_owned()),
    ] {
        assert_hidden(&format!("{error:?}"));
        assert_hidden(&error.to_string());
    }
}

#[test]
fn a_notification_error_names_its_kind_without_the_payload() {
    let cases = [
        (
            ConfigNotification::from_payload(&format!("{{{SECRET}")),
            "json",
        ),
        (
            ConfigNotification::from_payload(r#"{"scope":"team","revision":1}"#),
            "unknown_scope",
        ),
        (
            ConfigNotification::from_payload(r#"{"scope":"org","revision":1}"#),
            "invalid_org_id",
        ),
        (
            ConfigNotification::from_payload(r#"{"scope":"org","org_id":"x","revision":1}"#),
            "invalid_org_id",
        ),
    ];
    for (parsed, kind) in cases {
        let error = parsed.unwrap_err();
        assert_eq!(error.kind(), kind, "{error:?}");
    }
    assert_eq!(
        NotificationError::InvalidExternalId(SECRET.to_owned()).kind(),
        "invalid_external_id"
    );
}

#[test]
fn a_catalog_store_failure_is_a_database_failure_or_an_undecodable_active_catalog() {
    assert_eq!(
        SnapshotError::from(CatalogStoreError::Db("gone".to_owned())),
        SnapshotError::Db("gone".to_owned())
    );
    match SnapshotError::from(CatalogStoreError::Corrupt("digest".to_owned())) {
        SnapshotError::Decode { table, id, reason } => {
            assert_eq!(table, "catalog_versions");
            assert_eq!(id, "active");
            assert!(reason.contains("digest"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn identity_rows_print_without_password_hashes_token_hashes_or_networks() {
    let local = LocalCredential {
        user: UserId::new(Ulid::new()),
        phc: Some(format!("argon2id-{SECRET}")),
        status: UserStatus::Active,
        home_org: Some(OrgId::new(Ulid::new())),
        is_platform_admin: true,
    };
    let rendered = format!("{local:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("Active"), "{rendered}");
    assert!(rendered.contains("is_platform_admin: true"), "{rendered}");

    let net: ipnet::IpNet = "10.0.0.0/8".parse().unwrap();
    let row = ScimTokenRow {
        id: ScimTokenId::new(Ulid::new()),
        provider: IdentityProviderId::new(Ulid::new()),
        token_hash: [0x5a; 32],
        expires_at: at(1_900_000_000),
        revoked: false,
        allowed_cidrs: Some(vec![net]),
    };
    let rendered = format!("{row:?}");
    assert!(!rendered.contains("90, 90"), "{rendered}");
    assert!(!rendered.contains("10.0.0.0"), "{rendered}");
    assert!(rendered.contains("revoked: false"), "{rendered}");

    let new = NewScimToken {
        id: ScimTokenId::new(Ulid::new()),
        token_hash: [0x5a; 32],
        prefix: "scim_ab".to_owned(),
        expires_at: at(1_900_000_000),
        allowed_cidrs: Some(vec![net]),
        idempotency: None,
    };
    let rendered = format!("{new:?}");
    assert!(!rendered.contains("90, 90"), "{rendered}");
    assert!(rendered.contains("scim_ab"), "{rendered}");
}

#[test]
fn mcp_messages_and_launches_print_without_tokens_or_resolved_secrets() {
    let sid = SessionId::new("session-0123456789abcdef").unwrap();
    assert_eq!(
        format!("{:?}", InstanceMsg::NewEvents(sid.clone())),
        "NewEvents"
    );
    let revoke = format!(
        "{:?}",
        InstanceMsg::Revoke {
            sid: sid.clone(),
            epoch: 4
        }
    );
    assert!(revoke.contains("epoch: 4"), "{revoke}");
    assert!(!revoke.contains("0123456789abcdef"), "{revoke}");

    let token = SubjectToken {
        value: SecretValue::new(SECRET),
        token_type: litellm_ports::mcp::TOKEN_TYPE_ID_TOKEN.to_owned(),
    };
    let rendered = format!("{token:?}");
    assert_hidden(&rendered);
    assert!(rendered.contains("token-type:id_token"), "{rendered}");

    let launch = StdioLaunch {
        server: McpServerId::new(Ulid::new()),
        spec: SpecRef {
            spec_id: McpStdioSpecId::new(Ulid::new()),
            version: 2,
        },
        org: OrgId::new(Ulid::new()),
        isolation_key: "shared".to_owned(),
        env: vec![("API_TOKEN".to_owned(), SecretValue::new(SECRET))],
    };
    let rendered = format!("{launch:?}");
    assert_hidden(&rendered);
    assert!(!rendered.contains("API_TOKEN"), "{rendered}");
    assert!(rendered.contains("shared"), "{rendered}");
}

fn staged_file(field: &str, bytes: &'static [u8]) -> StagedFile {
    StagedFile {
        field: field.to_owned(),
        filename: Some("clip.wav".to_owned()),
        content_type: Some("audio/wav".to_owned()),
        data: Bytes::from_static(bytes),
        duration_seconds: None,
        dimensions: None,
    }
}

#[test]
fn a_staged_upload_counts_its_bytes_prints_no_file_content_and_is_never_rebuilt_from_json() {
    let staged = Staged {
        fields: serde_json::json!({"model": "whisper"}),
        files: vec![
            staged_file("file", CONTENT.as_bytes()),
            staged_file("extra", b"1234"),
        ],
    };
    assert_eq!(
        staged.total_bytes(),
        u64::try_from(CONTENT.len() + 4).unwrap()
    );
    let rendered = format!("{:?}", staged.files[0]);
    assert_hidden(&rendered);
    assert!(rendered.contains("file"), "{rendered}");
    let json = serde_json::to_value(&staged).unwrap();
    let error = serde_json::from_value::<Staged<serde_json::Value>>(json).unwrap_err();
    assert!(error.to_string().contains("cannot be rebuilt"), "{error}");
}
