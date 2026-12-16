//! The inputs of a stdio launch beyond `stdio_inputs`: the server rows of the configuration
//! snapshot, a spec, credential or variable store that cannot be read, a credential of the wrong
//! kind, an isolation no runner knows, and the caller's values read once per launch.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use litellm_app::mcp::server_credentials::{SecretFailure, ServerSecret, ServerSecrets};
use litellm_app::mcp::stdio_inputs::{ServerRows, ServerStdioInputs};
use litellm_domain::ids::{CredentialId, McpServerId, McpStdioSpecId, OrgId, UserId};
use litellm_domain::mcp::auth::UpstreamAuth;
use litellm_domain::mcp::filter::ServerFilter;
use litellm_domain::mcp::server::{
    ApprovalStatus, McpServerDef, NetworkExposure, ProtocolPin, UpstreamTransport, Visibility,
};
use litellm_domain::mcp::stdio::{EnvItem, Isolation};
use litellm_domain::mcp::variable::{McpVariable, Resolved, VarScope};
use litellm_domain::sandbox::wire::WireSpec;
use litellm_ports::config::McpServerRow;
use litellm_ports::mcp::{
    CallContext, CallerScope, ClientKey, CredentialSource, NewStdioSpec, OutboundHeaders,
    ResolvedCredential, StdioInputError, StdioInputs, StdioSpecRepo, StdioSpecRepoError,
    StoredStdioSpec, StoredUserVariables, UserCredentialError, UserVariableStore,
};
use litellm_ports::tenancy::AuditEntry;
use litellm_test_suite::runner_harness::fixture_spec;
use litellm_util::secret::SecretValue;
use tokio_util::sync::CancellationToken;
use ulid::Ulid;

use crate::app::router::fixture::World;

/// The spec store: the one spec it holds, or a read failure.
struct Specs(Option<StoredStdioSpec>);

impl StdioSpecRepo for Specs {
    async fn create(
        &self,
        _: &AuditEntry,
        _: &NewStdioSpec,
        _: Option<&litellm_ports::idempotency::IdempotencyKey>,
    ) -> Result<litellm_ports::idempotency::Guarded<StoredStdioSpec>, StdioSpecRepoError> {
        Err(StdioSpecRepoError::Db("read only".to_owned()))
    }

    async fn get(&self, _: McpStdioSpecId) -> Result<Option<StoredStdioSpec>, StdioSpecRepoError> {
        match &self.0 {
            Some(stored) => Ok(Some(stored.clone())),
            None => Err(StdioSpecRepoError::Db("the spec store is down".to_owned())),
        }
    }

    async fn list(&self) -> Result<Vec<StoredStdioSpec>, StdioSpecRepoError> {
        Ok(self.0.iter().cloned().collect())
    }

    async fn deprecate(
        &self,
        _: &AuditEntry,
        _: McpStdioSpecId,
    ) -> Result<StoredStdioSpec, StdioSpecRepoError> {
        Err(StdioSpecRepoError::Db("read only".to_owned()))
    }
}

/// The caller's own values, or a store failure; it counts its reads.
struct Vars {
    values: Option<Resolved>,
    reads: Arc<AtomicUsize>,
}

impl UserVariableStore for Vars {
    async fn get(
        &self,
        _: UserId,
        _: McpServerId,
    ) -> Result<Option<StoredUserVariables>, UserCredentialError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        match &self.values {
            Some(values) => Ok(Some(StoredUserVariables {
                values: values.clone(),
                version: 1,
            })),
            None => Err(UserCredentialError::Db(
                "the variable store is down".to_owned(),
            )),
        }
    }

    async fn put(
        &self,
        _: UserId,
        _: OrgId,
        _: McpServerId,
        _: &Resolved,
        _: &AuditEntry,
    ) -> Result<u64, UserCredentialError> {
        Err(UserCredentialError::Db("read only".to_owned()))
    }

    async fn delete(
        &self,
        _: UserId,
        _: McpServerId,
        _: &AuditEntry,
    ) -> Result<bool, UserCredentialError> {
        Err(UserCredentialError::Db("read only".to_owned()))
    }
}

/// The server's own credential and global values as scripted, counting the global reads.
struct Secrets {
    credential: Result<ServerSecret, SecretFailure>,
    globals: Result<Resolved, SecretFailure>,
    global_reads: Arc<AtomicUsize>,
}

impl ServerSecrets for Secrets {
    async fn global_values(&self, _: &McpServerRow) -> Result<Resolved, SecretFailure> {
        self.global_reads.fetch_add(1, Ordering::SeqCst);
        self.globals.clone()
    }

    async fn open(&self, _: &McpServerRow) -> Result<ServerSecret, SecretFailure> {
        self.credential.clone()
    }

    async fn open_credential(
        &self,
        _: &McpServerRow,
        _: CredentialId,
    ) -> Result<ServerSecret, SecretFailure> {
        Err(SecretFailure::NotFound)
    }

    async fn client_key(&self, _: &McpServerRow) -> Result<ClientKey, SecretFailure> {
        Err(SecretFailure::NotFound)
    }
}

fn variable(name: &str, scope: VarScope) -> McpVariable {
    McpVariable {
        name: name.to_owned(),
        scope,
        secret: true,
        description: None,
    }
}

fn def(owner_org: Option<OrgId>, spec: McpStdioSpecId) -> McpServerDef {
    McpServerDef {
        owner_org,
        name: "fixture".to_owned(),
        alias: None,
        short_prefix: None,
        transport: UpstreamTransport::Stdio,
        url: None,
        protocol: ProtocolPin::Auto,
        stdio_spec: Some(spec),
        openapi_spec: None,
        auth: UpstreamAuth::None,
        static_headers: BTreeMap::new(),
        forward_headers: Vec::new(),
        visibility: Visibility::AllKeys,
        network_exposure: NetworkExposure::Public,
        approval_status: ApprovalStatus::Active,
    }
}

fn row(def: McpServerDef, credential: CredentialId) -> McpServerRow {
    McpServerRow {
        id: McpServerId::new(Ulid::new()),
        def,
        credential_id: Some(credential),
        variables_credential_id: None,
        oauth_client: None,
        variables: vec![
            variable("GLOBAL", VarScope::Global),
            variable("MINE", VarScope::User),
        ],
        allow_caller_credential_override: false,
        filter: ServerFilter::default(),
        prompts_enabled: true,
        resources_enabled: true,
        timeout: Duration::from_secs(5),
        rpm: None,
        max_concurrent_requests: None,
        features: Default::default(),
        version: 1,
        default_price: Some(litellm_domain::money::Money::ZERO),
    }
}

fn stored(id: McpStdioSpecId, isolation: Isolation, env: Vec<EnvItem>) -> StoredStdioSpec {
    let mut spec = fixture_spec(isolation, &[], Vec::new());
    spec.env = env;
    StoredStdioSpec {
        id,
        version: 2,
        spec: WireSpec::from_spec(
            &spec,
            &BTreeMap::from([
                ("GLOBAL".to_owned(), VarScope::Global),
                ("MINE".to_owned(), VarScope::User),
            ]),
        ),
        created_by: UserId::new(Ulid::new()),
        created_at: Timestamp::from_second(1_800_000_000).unwrap(),
        deprecated_at: None,
    }
}

fn ctx(user: Option<UserId>) -> CallContext {
    CallContext {
        request_id: "r".to_owned(),
        principal_ref: None,
        deadline: Duration::from_secs(5),
        cancel: CancellationToken::new(),
        caller: CallerScope {
            org: Some(OrgId::new(Ulid::new())),
            user,
            session: None,
            headers: BTreeMap::new(),
        },
        server_requests: None,
    }
}

fn cred() -> ResolvedCredential {
    ResolvedCredential {
        headers: OutboundHeaders::default(),
        kind: CredentialSource::None,
        signer: None,
    }
}

/// One platform stdio server whose spec is `spec` (`None`: the spec store fails), published
/// in a snapshot that is also the source of the server rows.
struct Launch {
    inputs: ServerStdioInputs<Specs, Vars, Secrets, litellm_app::config::SnapshotHandle>,
    def: McpServerDef,
    user_reads: Arc<AtomicUsize>,
    global_reads: Arc<AtomicUsize>,
}

async fn launch(
    spec: impl FnOnce(McpStdioSpecId, CredentialId) -> Option<StoredStdioSpec>,
    user_values: Option<Resolved>,
    secrets: (
        Result<ServerSecret, SecretFailure>,
        Result<Resolved, SecretFailure>,
    ),
) -> Launch {
    let (spec_id, credential) = (
        McpStdioSpecId::new(Ulid::new()),
        CredentialId::new(Ulid::new()),
    );
    let def = def(None, spec_id);
    let mut world = World::new();
    world.mcp_global.servers = vec![row(def.clone(), credential)];
    let (user_reads, global_reads) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    Launch {
        inputs: ServerStdioInputs::new(
            Specs(spec(spec_id, credential)),
            Vars {
                values: user_values,
                reads: Arc::clone(&user_reads),
            },
            Secrets {
                credential: secrets.0,
                globals: secrets.1,
                global_reads: Arc::clone(&global_reads),
            },
            world.publish().await,
        ),
        def,
        user_reads,
        global_reads,
    }
}

fn readable() -> (
    Result<ServerSecret, SecretFailure>,
    Result<Resolved, SecretFailure>,
) {
    (
        Ok(ServerSecret::Value(SecretValue::new("server-api-key"))),
        Ok(Resolved::from([(
            "GLOBAL".to_owned(),
            SecretValue::new("global-token"),
        )])),
    )
}

fn user_variables(names: &[&str]) -> Vec<EnvItem> {
    names
        .iter()
        .map(|name| EnvItem::Variable {
            name: (*name).to_owned(),
            variable: "MINE".to_owned(),
        })
        .collect()
}

fn global_variables(names: &[&str]) -> Vec<EnvItem> {
    names
        .iter()
        .map(|name| EnvItem::Variable {
            name: (*name).to_owned(),
            variable: "GLOBAL".to_owned(),
        })
        .collect()
}

#[tokio::test]
async fn snapshot_rows_find_a_server_by_its_owner_and_its_name() {
    let spec = McpStdioSpecId::new(Ulid::new());
    let mut world = World::new();
    let platform = row(def(None, spec), CredentialId::new(Ulid::new()));
    let owned = row(def(Some(world.org), spec), CredentialId::new(Ulid::new()));
    world.mcp_global.servers = vec![platform.clone()];
    world.mcp_org.servers = vec![owned.clone()];
    let snapshot = world.publish().await;

    let found = |def: &McpServerDef| snapshot.row(def).map(|row| row.id);
    assert_eq!(found(&def(None, spec)), Some(platform.id));
    assert_eq!(found(&def(Some(world.org), spec)), Some(owned.id));
    assert_eq!(
        found(&def(Some(OrgId::new(Ulid::new())), spec)),
        None,
        "an organization the snapshot does not hold has no rows"
    );
    let mut renamed = def(None, spec);
    renamed.name = "other".to_owned();
    assert_eq!(found(&renamed), None);
}

#[tokio::test]
async fn a_spec_store_that_cannot_be_read_makes_the_launch_unavailable() {
    let l = launch(|_, _| None, None, readable()).await;
    let error = l
        .inputs
        .resolve(&l.def, &cred(), &ctx(None))
        .await
        .unwrap_err();
    assert_eq!(error, StdioInputError::Unavailable);
}

#[tokio::test]
async fn an_isolation_the_gateway_does_not_know_is_invalid() {
    let l = launch(
        |id, _| {
            let mut spec = stored(id, Isolation::Shared, Vec::new());
            spec.spec.isolation = "per_planet".to_owned();
            Some(spec)
        },
        None,
        readable(),
    )
    .await;
    let error = l
        .inputs
        .resolve(&l.def, &cred(), &ctx(None))
        .await
        .unwrap_err();
    assert_eq!(error, StdioInputError::Invalid);
}

#[tokio::test]
async fn a_server_credential_that_cannot_be_opened_or_is_not_a_value_fails_the_launch() {
    let credential_env = |credential| {
        vec![EnvItem::CredentialRef {
            name: "API_KEY".to_owned(),
            credential,
        }]
    };
    let cases = [
        (
            Err(SecretFailure::Unavailable),
            StdioInputError::Unavailable,
        ),
        (Ok(ServerSecret::None), StdioInputError::Invalid),
    ];
    for (secret, expected) in cases {
        let l = launch(
            |id, credential| Some(stored(id, Isolation::Shared, credential_env(credential))),
            None,
            (secret, Ok(Resolved::new())),
        )
        .await;
        let error = l
            .inputs
            .resolve(&l.def, &cred(), &ctx(None))
            .await
            .unwrap_err();
        assert_eq!(error, expected);
    }
}

#[tokio::test]
async fn a_global_variable_store_that_fails_makes_the_launch_unavailable() {
    let l = launch(
        |id, _| Some(stored(id, Isolation::Shared, global_variables(&["TOKEN"]))),
        None,
        (Ok(ServerSecret::None), Err(SecretFailure::Unavailable)),
    )
    .await;
    let error = l
        .inputs
        .resolve(&l.def, &cred(), &ctx(None))
        .await
        .unwrap_err();
    assert_eq!(error, StdioInputError::Unavailable);
}

#[tokio::test]
async fn a_user_variable_store_that_fails_makes_the_launch_unavailable() {
    let l = launch(
        |id, _| Some(stored(id, Isolation::PerUser, user_variables(&["TOKEN"]))),
        None,
        readable(),
    )
    .await;
    let user = UserId::new(Ulid::new());
    let error = l
        .inputs
        .resolve(&l.def, &cred(), &ctx(Some(user)))
        .await
        .unwrap_err();
    assert_eq!(error, StdioInputError::Unavailable);
}

#[tokio::test]
async fn each_store_is_read_once_per_launch_however_many_variables_name_it() {
    let mut env = user_variables(&["TOKEN", "TOKEN_AGAIN"]);
    env.extend(global_variables(&["SHARED", "SHARED_AGAIN"]));
    let l = launch(
        |id, _| Some(stored(id, Isolation::PerUser, env)),
        Some(Resolved::from([(
            "MINE".to_owned(),
            SecretValue::new("user-token"),
        )])),
        readable(),
    )
    .await;
    let user = UserId::new(Ulid::new());
    let launched = l
        .inputs
        .resolve(&l.def, &cred(), &ctx(Some(user)))
        .await
        .unwrap();
    let env: BTreeMap<&str, &str> = launched
        .env
        .iter()
        .map(|(name, value)| (name.as_str(), value.expose()))
        .collect();
    assert_eq!(
        env,
        BTreeMap::from([
            ("TOKEN", "user-token"),
            ("TOKEN_AGAIN", "user-token"),
            ("SHARED", "global-token"),
            ("SHARED_AGAIN", "global-token"),
        ])
    );
    assert_eq!(launched.isolation_key, format!("user:{user}"));
    assert_eq!(launched.spec.version, 2);
    assert_eq!(l.user_reads.load(Ordering::SeqCst), 1);
    assert_eq!(l.global_reads.load(Ordering::SeqCst), 1);
}
