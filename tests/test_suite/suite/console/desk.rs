//! What a case that works a page cannot see from the browser: the rows the gateway wrote, what its
//! stand-ins were asked, and when it goes by what was just changed. A server on this machine tells
//! it to `console/e2e/support/desk.ts`; only this suite has one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use litellm_domain::ids::OrgId;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::revision::bump;
use litellm_ports::config::ConfigScope;
use litellm_test_suite::fake_s3::{Auth, FakeObjectStore};
use litellm_test_suite::fake_smtp::{FakeSmtp, TlsKind};
use litellm_test_suite::mcp_fixture::{FakeMcpConfig, FakeMcpUpstream};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_test_suite::server::ServerProcess;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use ulid::Ulid;

use crate::server::wait_until_applied;

/// What a stand-in for a provider is to answer: the document `json`, the `events` of a stream or
/// the plain `text`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    status: Option<u16>,
    json: Option<Value>,
    events: Option<Vec<String>>,
    text: Option<String>,
    content_type: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    delay_ms: u64,
}

impl Answer {
    fn reply(&self) -> Reply {
        let mut reply = match (&self.json, &self.events, &self.text) {
            (Some(document), _, _) => Reply::json(200, document),
            (None, Some(events), _) => {
                Reply::sse(&events.iter().map(String::as_str).collect::<Vec<_>>())
            }
            (None, None, Some(text)) => Reply::bytes("text/plain", text.as_bytes()),
            (None, None, None) => Reply::bytes("text/plain", b""),
        };
        if let Some(status) = self.status {
            reply.status = status;
        }
        if let Some(content_type) = &self.content_type {
            reply.content_type.clone_from(content_type);
        }
        let headers = self.headers.iter();
        headers
            .fold(reply, |reply, (name, value)| reply.with_header(name, value))
            .with_delay(Duration::from_millis(self.delay_ms))
    }
}

/// What a case asks to be put in the place of a service of somebody else.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Wanted {
    /// Records what it is asked and answers with `answers` in their order, then with the last.
    Http { answers: Vec<Answer> },
    /// An MCP server with the tools `echo` and `whoami`.
    Tools { authorization: Option<String> },
    /// A mail server that speaks TLS from the first byte.
    Mail {},
    /// An object store.
    Objects {},
}

enum StandIn {
    Http(RecordingServer),
    Tools(FakeMcpUpstream),
    Mail(FakeSmtp),
    Objects(FakeObjectStore),
}

/// Header names in lower case; of a name that comes twice the last.
fn named(headers: &HeaderMap) -> BTreeMap<&str, String> {
    let headers = headers.iter();
    headers
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.as_str(), value)
        })
        .collect()
}

impl StandIn {
    async fn start(wanted: Wanted) -> Result<StandIn, Refused> {
        Ok(match wanted {
            Wanted::Http { answers } => {
                let server = RecordingServer::start().await.map_err(broken)?;
                for answer in &answers {
                    server.queue(answer.reply());
                }
                StandIn::Http(server)
            }
            Wanted::Tools { authorization } => {
                let config = FakeMcpConfig {
                    required_authorization: authorization,
                    ..FakeMcpConfig::default()
                };
                StandIn::Tools(FakeMcpUpstream::start(config).await.map_err(broken)?)
            }
            Wanted::Mail {} => {
                StandIn::Mail(FakeSmtp::start(TlsKind::Implicit).await.map_err(broken)?)
            }
            Wanted::Objects {} => {
                StandIn::Objects(FakeObjectStore::start(Auth::None).await.map_err(broken)?)
            }
        })
    }

    /// How the gateway reaches it.
    fn place(&self) -> Result<Value, Refused> {
        Ok(match self {
            StandIn::Http(server) => json!({"url": server.base_url()}),
            StandIn::Tools(server) => json!({"url": server.url().map_err(broken)?}),
            StandIn::Mail(server) => json!({
                "url": format!("localhost:{}", server.port()),
                "port": server.port(),
                "ca_pem": server.ca_pem(),
            }),
            StandIn::Objects(server) => json!({"url": server.endpoint()}),
        })
    }

    /// Everything it was asked, in order.
    fn asked(&self) -> Vec<Value> {
        match self {
            StandIn::Http(server) => {
                let requests = server.requests().into_iter();
                let told = requests.map(|request| {
                    let headers: BTreeMap<String, &String> = request
                        .headers
                        .iter()
                        .map(|(name, value)| (name.to_ascii_lowercase(), value))
                        .collect();
                    json!({
                        "method": request.method, "path": request.path, "query": request.query,
                        "headers": headers, "text": request.text(), "json": request.json(),
                    })
                });
                told.collect()
            }
            StandIn::Tools(server) => {
                let sent = server.authorizations().into_iter();
                sent.map(|sent| json!({"headers": {"authorization": sent}}))
                    .collect()
            }
            StandIn::Mail(server) => {
                let messages = server.messages().into_iter();
                messages
                    .map(|mail| json!({"from": mail.from, "to": mail.to, "text": mail.data}))
                    .collect()
            }
            StandIn::Objects(server) => {
                let received = server.received().into_iter();
                let told = received.map(|request| {
                    json!({
                        "method": request.method.as_str(), "path": request.uri,
                        "headers": named(&request.headers),
                        "text": String::from_utf8_lossy(&request.body),
                    })
                });
                told.collect()
            }
        }
    }
}

type Refused = (StatusCode, String);

fn broken(error: impl std::fmt::Display) -> Refused {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

/// A document as JSON; this workspace builds `axum` without its own.
struct Json<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Json<T> {
    type Rejection = Refused;

    async fn from_request(asked: Request, state: &S) -> Result<Json<T>, Refused> {
        let body = Bytes::from_request(asked, state).await.map_err(broken)?;
        serde_json::from_slice(&body).map(Json).map_err(broken)
    }
}

impl IntoResponse for Json<Value> {
    fn into_response(self) -> Response {
        self.0.to_string().into_response()
    }
}

fn unknown(what: &str) -> Refused {
    (StatusCode::NOT_FOUND, format!("the desk knows no {what}"))
}

struct Shared {
    pool: PgPool,
    server: Arc<ServerProcess>,
    stand_ins: Mutex<Vec<Arc<StandIn>>>,
    /// The defects each case found to be there still, by its title.
    lacking: Mutex<BTreeMap<String, BTreeSet<String>>>,
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn stand_in(&self, id: usize) -> Result<Arc<StandIn>, Refused> {
        let known = locked(&self.stand_ins).get(id).cloned();
        known.ok_or_else(|| unknown(&format!("stand-in {id}")))
    }
}

/// Defines `rows_of` for the tables the cases look into: every name makes a query of its own, which
/// is checked against the schema when the suite is built.
macro_rules! tables {
    ($($table:tt)+) => {
        /// The whole rows of `table` that hold the values of `holding`; `None` for a table that is
        /// not in the list.
        async fn rows_of(
            pool: &PgPool,
            table: &str,
            holding: &Value,
        ) -> Result<Option<Vec<Value>>, sqlx::Error> {
            match table {
                $($table => sqlx::query_scalar!(
                    "SELECT to_jsonb(t) AS \"row!\" FROM " + $table + " t WHERE to_jsonb(t) @> $1",
                    holding
                )
                .fetch_all(pool)
                .await
                .map(Some),)+
                _ => Ok(None),
            }
        }
    };
}

tables! {
    "access_group_members" "access_groups" "agent_identities" "agents" "alert_channels"
    "alert_deliveries" "alert_detector_settings" "alert_routes" "alert_silences" "api_keys"
    "audit_log" "billing_operations" "bootstrap_state" "budget_accounts" "budget_adjustments"
    "catalog_versions" "claude_code_plugins" "content_filter_lists" "cost_adjustments"
    "credentials" "deployment_health_checks" "deployments" "email_event_settings" "export_runs"
    "grants" "guardrail_configs" "guardrail_results" "identity_providers" "idp_role_mappings"
    "integrations" "invitations" "limit_policy_templates" "managed_resources"
    "mcp_openapi_specs" "mcp_server_health" "mcp_servers" "mcp_settings" "mcp_toolset_tools"
    "mcp_toolsets" "mcp_user_credentials" "mcp_user_variables" "memberships" "memories"
    "model_groups" "org_email_domains" "organizations" "passthrough_endpoints"
    "past_memberships" "platform_settings" "plugin_consents" "plugins" "policies"
    "policy_attachments" "price_override_versions" "projects" "prompt_sync_runs"
    "prompt_versions" "prompts" "request_log_bodies" "request_logs" "request_rollups"
    "router_profiles" "scim_change_guard" "scim_tokens" "search_tools" "settings"
    "shadow_eval_attempts" "shadow_eval_jobs" "skills" "spend_events" "spend_exports"
    "spend_rollups" "subscription_accounts" "tags" "teams" "tool_policies"
    "tool_policy_overrides" "tools" "ui_assets" "ui_plugins" "user_identities"
    "user_provider_connections" "users" "workflow_events" "workflow_messages" "workflow_runs"
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rows {
    table: String,
    holding: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lacking {
    case: String,
    defect: String,
}

/// A budget of one membership: nothing in the management API sets it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberLimits {
    membership: Ulid,
    org: OrgId,
    limit_policy: Value,
}

/// A model group that routes by a profile: nothing in the management API makes one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouterGroup {
    name: String,
    profile: Ulid,
}

type Told = Result<Json<Value>, Refused>;

async fn rows(State(desk): State<Arc<Shared>>, Json(asked): Json<Rows>) -> Told {
    let rows = rows_of(&desk.pool, &asked.table, &asked.holding).await;
    let rows = rows.map_err(broken)?;
    let rows = rows.ok_or_else(|| unknown(&format!("table {}", asked.table)))?;
    Ok(Json(Value::Array(rows)))
}

/// Answers once the gateway goes by everything that has been changed so far.
async fn settled(State(desk): State<Arc<Shared>>) -> Told {
    let mut conn = desk.pool.acquire().await.map_err(broken)?;
    wait_until_applied(&mut conn, &desk.server).await;
    Ok(Json(Value::Null))
}

async fn stand_in(State(desk): State<Arc<Shared>>, Json(wanted): Json<Wanted>) -> Told {
    let made = StandIn::start(wanted).await?;
    let mut place = made.place()?;
    let mut known = locked(&desk.stand_ins);
    place["id"] = known.len().into();
    known.push(Arc::new(made));
    Ok(Json(place))
}

async fn asked(State(desk): State<Arc<Shared>>, Path(id): Path<usize>) -> Told {
    Ok(Json(Value::Array(desk.stand_in(id)?.asked())))
}

async fn answers(
    State(desk): State<Arc<Shared>>,
    Path(id): Path<usize>,
    Json(answers): Json<Vec<Answer>>,
) -> Told {
    match &*desk.stand_in(id)? {
        StandIn::Http(server) => {
            for answer in &answers {
                server.queue(answer.reply());
            }
            Ok(Json(Value::Null))
        }
        StandIn::Tools(_) | StandIn::Mail(_) | StandIn::Objects(_) => {
            Err(unknown(&format!("answers for stand-in {id}")))
        }
    }
}

async fn lacking(State(desk): State<Arc<Shared>>, Json(found): Json<Lacking>) -> Told {
    let mut lacking = locked(&desk.lacking);
    lacking.entry(found.case).or_default().insert(found.defect);
    Ok(Json(Value::Null))
}

async fn member_limits(State(desk): State<Arc<Shared>>, Json(wanted): Json<MemberLimits>) -> Told {
    let mut tx = desk.pool.begin().await.map_err(broken)?;
    let done = sqlx::query!(
        "UPDATE memberships SET limit_policy = $2, version = version + 1 WHERE id = $1",
        to_uuid(wanted.membership),
        wanted.limit_policy
    )
    .execute(&mut *tx)
    .await
    .map_err(broken)?;
    if done.rows_affected() != 1 {
        return Err(unknown("such membership"));
    }
    let scope = ConfigScope::Org(wanted.org);
    bump(&mut tx, &scope).await.map_err(broken)?;
    tx.commit().await.map_err(broken)?;
    Ok(Json(Value::Null))
}

async fn router_group(State(desk): State<Arc<Shared>>, Json(wanted): Json<RouterGroup>) -> Told {
    let id = Ulid::new();
    let mut tx = desk.pool.begin().await.map_err(broken)?;
    sqlx::query!(
        "INSERT INTO model_groups (id, name, kind, router_profile_id)
         VALUES ($1, $2, 'smart_router', $3)",
        to_uuid(id),
        wanted.name,
        to_uuid(wanted.profile)
    )
    .execute(&mut *tx)
    .await
    .map_err(broken)?;
    bump(&mut tx, &ConfigScope::Global).await.map_err(broken)?;
    tx.commit().await.map_err(broken)?;
    Ok(Json(json!({"id": id.to_string()})))
}

pub(super) struct Desk {
    url: String,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Desk {
    /// A desk for `server`, the gateway on `database`.
    pub(super) async fn open(database: &str, server: Arc<ServerProcess>) -> Desk {
        let pool = PgPoolOptions::new().max_connections(2);
        let shared = Arc::new(Shared {
            pool: pool.connect(database).await.unwrap(),
            server,
            stand_ins: Mutex::default(),
            lacking: Mutex::default(),
        });
        let app = Router::new()
            .route("/rows", post(rows))
            .route("/settled", post(settled))
            .route("/stand-ins", post(stand_in))
            .route("/stand-ins/{id}/asked", post(asked))
            .route("/stand-ins/{id}/answers", post(answers))
            .route("/lacking", post(lacking))
            .route("/member-limits", post(member_limits))
            .route("/router-groups", post(router_group))
            .with_state(Arc::clone(&shared));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Desk { url, shared, task }
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    /// The defects each case found to be there still, by its title.
    pub(super) fn lacking(&self) -> BTreeMap<String, BTreeSet<String>> {
        locked(&self.shared.lacking).clone()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.task.abort();
    }
}
