//! The providers of the international sites, `byteplus`, `dashscope` and `tencent`, through the
//! gateway process: what a client sends, what a recording upstream receives for it and what the
//! ledger settles.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use litellm_app::UlidGen;
use litellm_domain::cost::catalog::parse_document;
use litellm_infra_postgres::catalog::PgCatalogStore;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::pools::PgPools;
use litellm_ports::catalog::{CatalogStore, DocKind};
use litellm_test_suite::catalog_fixture::embedded_entries;
use litellm_test_suite::pg::{heavy_slot, test_pool_sizes};
use litellm_test_suite::recording_server::{Recorded, RecordingServer, Reply};
use litellm_test_suite::server::ServerProcess;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use ulid::Ulid;

use crate::app::inference::images::multipart;
use crate::infra_postgres::billing::pools_config;
use crate::server::p3_wiring::{Reply as Answer, UPSTREAM_KEY, post_request, send};
use crate::server::p6_wiring::{ADMIN_EMAIL, MASTER, http, with_master_key};
use crate::server::{Fixture, STARTUP, set, wait_until_applied};

const CHAT: &str = "/v1/chat/completions";
const RESPONSES: &str = "/v1/responses";
const MESSAGES: &str = "/v1/messages";
const EMBEDDINGS: &str = "/v1/embeddings";
const EDITS: &str = "/v1/images/edits";

/// The base paths of the vendors' hosts, as their specs declare them.
const ARK: &str = "/api/v3";
const BAILIAN: &str = "/compatible-mode/v1";
const TOKENHUB: &str = "/v1";

const SEED: &str = "seed-2-0-lite-260428";
const DEEPSEEK_FLASH: &str = "deepseek-v4-1-flash-261214";
const SEEDREAM: &str = "dola-seedream-5-5-261028";
const SEEDANCE: &str = "dreamina-seedance-2-0-260128";

/// How long a finished call may take to be settled, a video job to be polled included.
const SETTLE: Duration = Duration::from_secs(60);

/// A picture of 16 by 16 whose bytes are all ASCII, so a form that holds it is text.
const PICTURE: &str = "GIF89a\x10\0\x10\0\0\0\0;";

fn dollars(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn id_of(made: &Value) -> String {
    made["id"].as_str().unwrap().to_owned()
}

/// Whose budget a call counts against: nobody's, or a key's own hard budget.
#[derive(Clone, Copy)]
enum Key {
    Soft,
    Hard,
}

/// The wire format of a language model call.
#[derive(Clone, Copy, Debug)]
enum Wire {
    Chat,
    Responses,
    Messages,
}

impl Wire {
    fn endpoint(self) -> &'static str {
        match self {
            Wire::Chat => CHAT,
            Wire::Responses => RESPONSES,
            Wire::Messages => MESSAGES,
        }
    }

    /// The field a client limits the output with.
    fn cap(self) -> &'static str {
        match self {
            Wire::Chat | Wire::Messages => "max_tokens",
            Wire::Responses => "max_output_tokens",
        }
    }

    /// A request to `group` without an output limit.
    fn uncapped(self, group: &str) -> Value {
        match self {
            Wire::Chat | Wire::Messages => {
                json!({"model": group, "messages": [{"role": "user", "content": "hi"}]})
            }
            Wire::Responses => json!({"model": group, "input": "hi"}),
        }
    }

    /// A request to `group` for at most 64 tokens.
    fn request(self, group: &str) -> Value {
        let mut body = self.uncapped(group);
        body[self.cap()] = json!(64);
        body
    }

    /// 1,000 tokens in and 500 out.
    fn usage(self) -> Value {
        match self {
            Wire::Chat => {
                json!({"prompt_tokens": 1000, "completion_tokens": 500, "total_tokens": 1500})
            }
            Wire::Responses => {
                json!({"input_tokens": 1000, "output_tokens": 500, "total_tokens": 1500})
            }
            Wire::Messages => json!({"input_tokens": 1000, "output_tokens": 500}),
        }
    }

    fn reply_with(self, usage: &Value) -> Reply {
        let body = match self {
            Wire::Chat => json!({
                "id": "chatcmpl-1", "object": "chat.completion", "created": 1_793_084_842,
                "model": "m",
                "choices": [{
                    "index": 0, "finish_reason": "stop",
                    "message": {"role": "assistant", "content": "ok"}
                }],
                "usage": usage
            }),
            Wire::Responses => json!({
                "id": "resp_1", "object": "response", "created_at": 1_793_084_842,
                "status": "completed", "model": "m",
                "output": [{
                    "type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "ok", "annotations": []}]
                }],
                "usage": usage
            }),
            Wire::Messages => json!({
                "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
                "content": [{"type": "text", "text": "ok"}],
                "stop_reason": "end_turn", "stop_sequence": null, "usage": usage
            }),
        };
        Reply::json(200, &body)
    }

    fn reply(self) -> Reply {
        self.reply_with(&self.usage())
    }

    /// The answer of [`Wire::reply`] as a stream. A Messages stream reports the whole input twice,
    /// in `message_start` and in `message_delta`, as the BytePlus Messages page shows it.
    fn stream(self) -> Reply {
        match self {
            Wire::Chat => {
                let chunk = |choices: Value, usage: Value| {
                    json!({
                        "id": "chatcmpl-1", "object": "chat.completion.chunk",
                        "created": 1_793_084_842, "model": "m", "choices": choices, "usage": usage
                    })
                    .to_string()
                };
                let text = json!([{
                    "index": 0, "delta": {"role": "assistant", "content": "ok"},
                    "finish_reason": null
                }]);
                let end = json!([{"index": 0, "delta": {}, "finish_reason": "stop"}]);
                Reply::sse(&[
                    &chunk(text, Value::Null),
                    &chunk(end, Value::Null),
                    &chunk(json!([]), self.usage()),
                    "[DONE]",
                ])
            }
            Wire::Responses => {
                let response = |status: &str| {
                    json!({
                        "id": "resp_1", "object": "response", "created_at": 1_793_084_842,
                        "model": "m", "status": status, "output": []
                    })
                };
                let mut completed = response("completed");
                completed["usage"] = self.usage();
                let events = [
                    json!({"type": "response.created", "response": response("in_progress")}),
                    json!({
                        "type": "response.output_text.delta", "item_id": "msg_1",
                        "output_index": 0, "content_index": 0, "delta": "ok"
                    }),
                    json!({"type": "response.completed", "response": completed}),
                ];
                named_events(&events)
            }
            Wire::Messages => {
                let usage = |output: u64| {
                    json!({
                        "input_tokens": 1000, "output_tokens": output,
                        "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0
                    })
                };
                let events = [
                    json!({"type": "message_start", "message": {
                        "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
                        "content": [], "stop_reason": null, "stop_sequence": null,
                        "usage": usage(0)
                    }}),
                    json!({
                        "type": "content_block_start", "index": 0,
                        "content_block": {"type": "text", "text": ""}
                    }),
                    json!({
                        "type": "content_block_delta", "index": 0,
                        "delta": {"type": "text_delta", "text": "ok"}
                    }),
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({
                        "type": "message_delta",
                        "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                        "usage": usage(500)
                    }),
                    json!({"type": "message_stop"}),
                ];
                named_events(&events)
            }
        }
    }
}

/// A stream of `events`, each under the name in its `type`.
fn named_events(events: &[Value]) -> Reply {
    let body: String = events
        .iter()
        .map(|event| {
            let name = event["type"].as_str().unwrap();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect();
    Reply::bytes("text/event-stream", body.as_bytes())
}

/// The first event of type `kind` in the stream a client got.
fn event_of(answer: &Answer, kind: &str) -> Value {
    answer
        .body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
        .find(|event| event["type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} in {}", answer.body))
}

/// Every output limit in a request, by the name it goes under.
fn caps(sent: &Recorded) -> Vec<(&'static str, u64)> {
    let body = sent.json();
    ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .into_iter()
        .filter_map(|name| Some((name, body.get(name)?.as_u64()?)))
        .collect()
}

/// A call that was served: the one request the upstream received for it, what the client got and
/// what the ledger settled.
struct Served {
    sent: Recorded,
    answer: Answer,
    cost: Decimal,
}

/// A gateway process with its stores, the upstream of all its deployments and two keys of one team.
struct Intl {
    server: ServerProcess,
    upstream: RecordingServer,
    pool: PgPool,
    org: String,
    soft: String,
    hard: String,
    names: AtomicU32,
    /// Dropped last: the database of the process above.
    _fx: Fixture,
}

impl Intl {
    async fn open(case: &str) -> Intl {
        Intl::over(Fixture::new(case), case).await
    }

    /// The gateway over the stores of `fx`, as a test left them.
    async fn over(fx: Fixture, case: &str) -> Intl {
        let mut config = with_master_key(&fx);
        let loopback = toml::Value::Array(vec!["127.0.0.0/8".into()]);
        set(&mut config, "http.egress.allow_private_cidrs", loopback);
        for limit in ["read_per_min", "write_per_min"] {
            set(
                &mut config,
                &format!("admin.rate_limit.{limit}"),
                100_000.into(),
            );
        }
        let server = fx.spawn(case, &config, &[]);
        server.wait_ready(STARTUP).await.unwrap();
        let mut intl = Intl {
            server,
            upstream: RecordingServer::start().await.unwrap(),
            pool: fx.db.pool().await.unwrap(),
            org: String::new(),
            soft: String::new(),
            hard: String::new(),
            names: AtomicU32::new(0),
            _fx: fx,
        };
        let admin = json!({"email": ADMIN_EMAIL, "password": "initial-admin-password"});
        intl.manage("bootstrap", &admin).await;
        intl.org = id_of(&intl.manage("organizations", &json!({"name": "intl"})).await);
        let team = json!({"name": "intl", "org_id": intl.org});
        let team = id_of(&intl.manage("teams", &team).await);
        let account = json!({"name": "intl", "role": "platform_admin", "team_id": team});
        let account = id_of(&intl.manage("service-accounts", &account).await);
        let budget = json!({"hard_limit": "1000", "soft_limit": null, "period": "month"});
        intl.soft = intl.make_key(&team, &account, "soft", &Value::Null).await;
        intl.hard = intl
            .make_key(&team, &account, "hard", &json!({"budget": budget}))
            .await;
        intl
    }

    async fn make_key(&self, team: &str, account: &str, name: &str, limits: &Value) -> String {
        let key = json!({
            "team_id": team, "owner": {"service_account_id": account}, "name": name,
            "scopes": ["inference"], "limit_policy": limits,
        });
        let made = self.manage("keys", &key).await;
        made["secret"].as_str().unwrap().to_owned()
    }

    /// A name no other object of this gateway has.
    fn name(&self) -> String {
        format!("intl-{}", self.names.fetch_add(1, Ordering::Relaxed))
    }

    /// Posts `body` to `path` of the management API as the master key.
    async fn manage(&self, path: &str, body: &Value) -> Value {
        let headers = [
            ("Authorization", format!("Bearer {MASTER}")),
            ("Content-Type", "application/json".to_owned()),
            ("Idempotency-Key", self.name()),
        ];
        let headers = headers.each_ref().map(|(name, value)| (*name, &**value));
        let path = format!("/admin/v1/{path}");
        let (status, text) = http(&self.server, "POST", &path, &headers, &body.to_string()).await;
        assert!(matches!(status, 200 | 201), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Reads `path` with `bearer`.
    async fn read(&self, bearer: &str, path: &str) -> Value {
        let bearer = format!("Bearer {bearer}");
        let headers = [("Authorization", &*bearer)];
        let (status, text) = http(&self.server, "GET", path, &headers, "").await;
        assert_eq!(status, 200, "{path}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Waits until the gateway goes by everything the management API has changed so far.
    async fn wait_until_applied(&self) {
        let mut conn = self.pool.acquire().await.unwrap();
        wait_until_applied(&mut conn, &self.server).await;
    }

    /// The model group of a new deployment of `model` whose base is `path` of the upstream.
    async fn deploy(&self, provider: &str, model: &str, path: &str) -> String {
        self.deploy_with(provider, model, path, &json!({})).await.0
    }

    /// The model group and the id of a new deployment.
    async fn deploy_with(
        &self,
        provider: &str,
        model: &str,
        path: &str,
        params: &Value,
    ) -> (String, String) {
        let name = self.name();
        let credential = json!({
            "owner_org_id": null, "name": name, "kind": "api_key",
            "payload": {"api_key": UPSTREAM_KEY},
        });
        let credential = self.manage("credentials", &credential).await;
        let group = json!({"owner_org_id": null, "name": name});
        let group = self.manage("model-groups", &group).await;
        let deployment = json!({
            "group_id": group["id"], "provider": provider, "upstream_model": model,
            "endpoint": self.endpoint(path), "credential_id": credential["id"], "params": params,
        });
        let deployment = self.manage("deployments", &deployment).await;
        let grant = json!({
            "grantee_kind": "org", "grantee_id": self.org, "model_group_id": group["id"],
        });
        self.manage("grants", &grant).await;
        self.wait_until_applied().await;
        (name, id_of(&deployment))
    }

    fn endpoint(&self, path: &str) -> Value {
        json!({"kind": "url", "base_url": format!("{}{path}", self.upstream.base_url())})
    }

    async fn set_price(&self, model: &str, price: &Value) {
        let body = json!({"key": model, "price": price});
        self.manage("price-overrides", &body).await;
    }

    fn secret(&self, key: Key) -> &str {
        match key {
            Key::Soft => &self.soft,
            Key::Hard => &self.hard,
        }
    }

    async fn call(&self, key: Key, endpoint: &str, body: &Value) -> Answer {
        let request = post_request(endpoint, Some(self.secret(key)), &[], &body.to_string());
        send(self.server.port(), &request).await
    }

    /// Asks `group` to edit pictures: a form of its texts and files, as a client uploads it.
    async fn edit(&self, group: &str, texts: &[(&str, &str)], files: &[&str]) -> Answer {
        const BOUNDARY: &str = "intl-boundary";
        let mut fields = vec![("model", group), ("prompt", "a fox")];
        fields.extend_from_slice(texts);
        let files: Vec<(&str, &str, &str, &[u8])> = files
            .iter()
            .map(|field| (*field, "a.gif", "image/gif", PICTURE.as_bytes()))
            .collect();
        let form = String::from_utf8(multipart(BOUNDARY, &fields, &files)).unwrap();
        let kind = format!("multipart/form-data; boundary={BOUNDARY}");
        let request = post_request(EDITS, Some(&self.soft), &[], &form);
        let request = request.replacen("application/json", &kind, 1);
        send(self.server.port(), &request).await
    }

    /// A call the upstream answers with `reply`.
    async fn served(&self, key: Key, reply: Reply, endpoint: &str, body: &Value) -> Served {
        let before = self.upstream.requests().len();
        self.upstream.queue(reply);
        let answer = self.call(key, endpoint, body).await;
        self.outcome(before, answer).await
    }

    /// The served call `answer` is of, sent after the upstream had received `before` requests.
    async fn outcome(&self, before: usize, answer: Answer) -> Served {
        assert_eq!(
            answer.status,
            200,
            "{}\n{}",
            answer.body,
            self.server.output_text()
        );
        let mut sent = self.upstream.requests().split_off(before);
        assert_eq!(sent.len(), 1, "one call is one request to the upstream");
        Served {
            sent: sent.remove(0),
            cost: self.settled(&answer).await,
            answer,
        }
    }

    /// A call refused with `status`, of which the upstream received nothing.
    async fn refused(&self, key: Key, endpoint: &str, body: &Value, status: u16) -> Value {
        let before = self.upstream.requests().len();
        let answer = self.call(key, endpoint, body).await;
        self.unsent(before, &answer, status)
    }

    fn unsent(&self, before: usize, answer: &Answer, status: u16) -> Value {
        assert_eq!(answer.status, status, "{}", answer.body);
        assert_eq!(
            self.upstream.requests().len(),
            before,
            "a refused call reached the upstream: {}",
            answer.body
        );
        answer.json()
    }

    /// What the one operation of the call `answer` is of was settled at.
    async fn settled(&self, answer: &Answer) -> Decimal {
        let id = answer.header("x-request-id").unwrap();
        let id: Ulid = id.strip_prefix("req_").unwrap().parse().unwrap();
        let deadline = Instant::now() + SETTLE;
        loop {
            let operations = sqlx::query!(
                "SELECT state, settled_amount FROM billing_operations WHERE request_id = $1",
                to_uuid(id)
            )
            .fetch_all(&self.pool)
            .await
            .unwrap();
            if let [operation] = operations.as_slice()
                && operation.state == "settled"
            {
                return operation.settled_amount.unwrap();
            }
            let states: Vec<&str> = operations.iter().map(|op| op.state.as_str()).collect();
            assert!(
                Instant::now() < deadline,
                "the call {id} is not settled: {states:?}\n{}",
                self.server.output_text()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// How many `contract_overage` events the ledger wrote, delivered or not, and how many
    /// deployments are paused for one.
    async fn overages(&self) -> (i64, usize) {
        const EVENT: &str = "contract_overage";
        let waiting = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM event_outbox o WHERE row_to_json(o)::text LIKE '%' || $1 || '%'"#,
            EVENT
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let delivered = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM event_log l WHERE row_to_json(l)::text LIKE '%' || $1 || '%'"#,
            EVENT
        )
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let paused = sqlx::query_scalar!(
            "SELECT deployment_id FROM deployment_contract_pauses ORDER BY deployment_id"
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        (waiting + delivered, paused.len())
    }
}

/// Acceptance 9 and 10. A Messages request always names its limit, so only chat and Responses can
/// come without one.
#[tokio::test(flavor = "multi_thread")]
async fn byteplus_text_endpoints() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_text").await;
    let seed = intl.deploy("byteplus", SEED, ARK).await;
    let deepseek = intl.deploy("byteplus", DEEPSEEK_FLASH, ARK).await;
    calls_reach_the_ark_paths(&intl, &seed).await;
    for (group, limit) in [(&seed, 65_536), (&deepseek, 131_072)] {
        for (wire, sent_as) in [
            (Wire::Chat, "max_completion_tokens"),
            (Wire::Responses, "max_output_tokens"),
        ] {
            let body = wire.uncapped(group);
            let served = intl
                .served(Key::Soft, wire.reply(), wire.endpoint(), &body)
                .await;
            assert_eq!(caps(&served.sent), [(sent_as, limit)], "{wire:?}");
        }
    }
    thinking_is_sent_only_in_the_words_of_the_vendor(&intl, &seed).await;
    responses_come_back_whole(&intl, &seed).await;
}

async fn calls_reach_the_ark_paths(intl: &Intl, group: &str) {
    let bearer = format!("Bearer {UPSTREAM_KEY}");
    let by_bearer = (Some(bearer.as_str()), None, None);
    let by_key = (None, Some(UPSTREAM_KEY), Some("2023-06-01"));
    for (wire, path, auth, cap) in [
        (
            Wire::Chat,
            "/api/v3/chat/completions",
            by_bearer,
            "max_completion_tokens",
        ),
        (
            Wire::Responses,
            "/api/v3/responses",
            by_bearer,
            "max_output_tokens",
        ),
        (
            Wire::Messages,
            "/api/compatible/v1/messages",
            by_key,
            "max_tokens",
        ),
    ] {
        for stream in [false, true] {
            let mut body = wire.request(group);
            body["stream"] = json!(stream);
            let reply = if stream { wire.stream() } else { wire.reply() };
            let served = intl.served(Key::Soft, reply, wire.endpoint(), &body).await;
            let sent = &served.sent;
            let case = format!("{wire:?}, stream {stream}");
            assert_eq!(
                (sent.method.as_str(), sent.path.as_str()),
                ("POST", path),
                "{case}"
            );
            let given = (
                sent.header("authorization"),
                sent.header("x-api-key"),
                sent.header("anthropic-version"),
            );
            assert_eq!(given, auth, "{case}");
            assert_eq!(sent.json()["model"], SEED, "{case}");
            assert_eq!(caps(sent), [(cap, 64)], "{case}");
            // 1,000 tokens at 0.25 and 500 at 2.00 a million.
            assert_eq!(served.cost, dollars("0.00125"), "{case}");
        }
    }
}

async fn thinking_is_sent_only_in_the_words_of_the_vendor(intl: &Intl, group: &str) {
    let mut body = Wire::Chat.request(group);
    body["thinking"] = json!({"type": "disabled"});
    let served = intl
        .served(Key::Soft, Wire::Chat.reply(), CHAT, &body)
        .await;
    assert_eq!(served.sent.json()["thinking"], json!({"type": "disabled"}));
    body["thinking"] = json!({"type": "adaptive"});
    let error = intl.refused(Key::Soft, CHAT, &body, 400).await;
    assert_eq!(error["error"]["code"], "upstream_bad_request", "{error}");
}

/// The vendor leaves fields out of its Responses answers that the format requires.
async fn responses_come_back_whole(intl: &Intl, group: &str) {
    let mut body = Wire::Responses.request(group);
    let bare = Reply::json(
        200,
        &json!({
            "id": "resp_1", "object": "response", "model": "m", "status": "completed",
            "created_at": "1793084842.5", "usage": Wire::Responses.usage()
        }),
    );
    let served = intl.served(Key::Soft, bare, RESPONSES, &body).await;
    let answer = served.answer.json();
    assert_eq!(answer["output"], json!([]), "{answer}");
    assert!(answer["created_at"].is_u64(), "{answer}");

    let response = json!({"id": "resp_1", "model": "m", "status": "in_progress"});
    let completed = json!({
        "id": "resp_1", "model": "m", "status": "completed", "usage": Wire::Responses.usage()
    });
    let item = json!({"type": "message", "id": "msg_1", "role": "assistant", "content": []});
    let bare = named_events(&[
        json!({"type": "response.created", "response": response}),
        json!({"type": "response.output_text.delta", "item_id": "msg_1", "delta": "ok"}),
        json!({"type": "response.output_item.done", "item": item}),
        json!({"type": "response.completed", "response": completed}),
    ]);
    body["stream"] = json!(true);
    let served = intl.served(Key::Soft, bare, RESPONSES, &body).await;
    let created = event_of(&served.answer, "response.created");
    assert_eq!(created["response"]["output"], json!([]), "{created}");
    let delta = event_of(&served.answer, "response.output_text.delta");
    assert_eq!(
        (&delta["output_index"], &delta["content_index"]),
        (&json!(0), &json!(0)),
        "{delta}"
    );
    let done = event_of(&served.answer, "response.output_item.done");
    assert_eq!(done["output_index"], json!(0), "{done}");
    assert_eq!(served.cost, dollars("0.00125"));
}

/// Acceptance 11 and R1, on a key with a hard budget: what a call reserves has to cover the audio
/// it is billed for, or its deployment is closed to hard budgets.
#[tokio::test(flavor = "multi_thread")]
async fn byteplus_audio() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_audio").await;
    let group = intl.deploy("byteplus", SEED, ARK).await;
    let part = json!({"type": "input_audio", "input_audio": {"data": "QQ==", "format": "wav"}});
    let chat = json!({
        "model": group, "max_tokens": 64, "messages": [{"role": "user", "content": [part]}]
    });
    let part = json!({"type": "input_audio", "audio_url": "data:audio/wav;base64,QQ=="});
    let responses = json!({
        "model": group, "max_output_tokens": 64, "input": [{"role": "user", "content": [part]}]
    });
    let heard_in_chat = |tokens: u64| {
        json!({
            "prompt_tokens": tokens, "prompt_tokens_details": {"audio_tokens": tokens},
            "completion_tokens": 0, "total_tokens": tokens
        })
    };
    let heard_in_responses = |tokens: u64| {
        json!({
            "input_tokens": tokens, "input_tokens_details": {"audio_tokens": tokens},
            "output_tokens": 0, "total_tokens": tokens
        })
    };
    // 3.75 dollars a million, 7.50 once the input is above 128,000 tokens.
    for (wire, body, usage, cost) in [
        (Wire::Chat, &chat, heard_in_chat(1_000), "0.00375"),
        (
            Wire::Responses,
            &responses,
            heard_in_responses(1_000),
            "0.00375",
        ),
        (Wire::Chat, &chat, heard_in_chat(200_000), "1.5"),
    ] {
        let reply = wire.reply_with(&usage);
        let served = intl.served(Key::Hard, reply, wire.endpoint(), body).await;
        assert!(served.sent.text().contains("QQ=="), "the audio is sent on");
        assert_eq!(served.cost, dollars(cost), "{wire:?} {usage}");
        assert_eq!(intl.overages().await, (0, 0), "{wire:?} {usage}");
    }
    let served = intl
        .served(
            Key::Hard,
            Wire::Chat.reply(),
            CHAT,
            &Wire::Chat.request(&group),
        )
        .await;
    assert_eq!(served.cost, dollars("0.00125"));
}

/// The vendor's answer to a call for one image of `size`, with the output tokens it reports or
/// without them.
fn image_reply(size: &str, tokens: bool) -> Reply {
    let mut body = json!({
        "model": "m", "created": 1_793_084_842,
        "data": [{"b64_json": "aGk=", "size": size, "output_format": "png"}]
    });
    if tokens {
        body["usage"] =
            json!({"generated_images": 1, "output_tokens": 16_384, "total_tokens": 16_384});
    }
    Reply::json(200, &body)
}

/// Acceptance 12 and 13.
#[tokio::test(flavor = "multi_thread")]
async fn byteplus_images() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_images").await;
    let group = intl.deploy("byteplus", SEEDREAM, ARK).await;
    images_are_billed_by_their_size(&intl, &group).await;
    edits_send_the_pictures_and_bill_them(&intl, &group).await;
    edits_the_vendor_cannot_do_are_refused(&intl, &group).await;
    a_watermark_is_refused_where_it_is_unknown(&intl).await;
}

async fn images_are_billed_by_their_size(intl: &Intl, group: &str) {
    for (size, sent_as, rendered, cost) in [
        (None, None, "2048x2048", "0.035"),
        (Some("auto"), None, "2048x2048", "0.035"),
        (Some("1024x1024"), Some("1024x1024"), "1024x1024", "0.020"),
        (Some("2K"), Some("2K"), "2048x2048", "0.035"),
        (Some("2880x2880"), Some("2880x2880"), "2880x2880", "0.079"),
    ] {
        for tokens in [false, true] {
            let mut body = json!({"model": group, "prompt": "a fox"});
            if let Some(size) = size {
                body["size"] = json!(size);
            }
            let reply = image_reply(rendered, tokens);
            let served = intl
                .served(Key::Soft, reply, "/v1/images/generations", &body)
                .await;
            let case = format!("{size:?}, tokens {tokens}");
            let sent = served.sent.json();
            assert_eq!(served.sent.path, "/api/v3/images/generations", "{case}");
            assert_eq!(
                (&sent["model"], &sent["prompt"]),
                (&json!(SEEDREAM), &json!("a fox")),
                "{case}"
            );
            assert_eq!(
                sent.get("size").and_then(Value::as_str),
                sent_as,
                "{case}: {sent}"
            );
            assert_eq!(served.cost, dollars(cost), "{case}");
        }
    }
}

async fn edits_send_the_pictures_and_bill_them(intl: &Intl, group: &str) {
    let before = intl.upstream.requests().len();
    intl.upstream.queue(image_reply("2048x2048", true));
    let answer = intl
        .edit(group, &[("watermark", "false")], &["image[]", "image[]"])
        .await;
    let served = intl.outcome(before, answer).await;
    let sent = served.sent.json();
    let picture = format!("data:image/gif;base64,{}", STANDARD.encode(PICTURE));
    assert_eq!(served.sent.path, "/api/v3/images/generations");
    assert_eq!(sent["image"], json!([picture, picture]));
    assert_eq!(sent["watermark"], json!(false), "a flag, not a text");
    // The image of 0.035 and two pictures of 0.008, 0.016 together.
    assert_eq!(served.cost, dollars("0.035") + dollars("0.016"));
}

/// The first edit is served, so what each of the others adds to it is what it is refused for.
async fn edits_the_vendor_cannot_do_are_refused(intl: &Intl, group: &str) {
    let before = intl.upstream.requests().len();
    intl.upstream.queue(image_reply("2048x2048", true));
    let answer = intl.edit(group, &[], &["image"]).await;
    let served = intl.outcome(before, answer).await;
    let picture = format!("data:image/gif;base64,{}", STANDARD.encode(PICTURE));
    assert_eq!(served.sent.json()["image"], json!([picture]));
    // The image of 0.035 and one picture of 0.008.
    assert_eq!(served.cost, dollars("0.043"));

    for (texts, files) in [
        (&[("n", "2")][..], &["image"][..]),
        (&[("user", "someone")], &["image"]),
        (&[], &["image", "mask"]),
    ] {
        let before = intl.upstream.requests().len();
        let answer = intl.edit(group, texts, files).await;
        let error = intl.unsent(before, &answer, 400);
        // Refused by the provider's own checks, not because the form could not be read.
        assert_eq!(
            error["error"]["code"], "upstream_bad_request",
            "{texts:?} {files:?}: {error}"
        );
    }
}

/// OpenAI takes the form of the same request as it is, so the watermark alone is what it refuses.
async fn a_watermark_is_refused_where_it_is_unknown(intl: &Intl) {
    let price = json!({"output_cost_per_image": 0.04});
    intl.set_price("openai/gpt-image-1", &price).await;
    let group = intl.deploy("openai", "gpt-image-1", "/v1").await;
    let before = intl.upstream.requests().len();
    let reply = json!({"created": 1_793_084_842, "data": [{"b64_json": "aGk="}]});
    intl.upstream.queue(Reply::json(200, &reply));
    let answer = intl.edit(&group, &[], &["image"]).await;
    let served = intl.outcome(before, answer).await;
    assert_eq!(served.sent.path, EDITS);

    let before = intl.upstream.requests().len();
    let answer = intl
        .edit(&group, &[("watermark", "false")], &["image"])
        .await;
    let error = intl.unsent(before, &answer, 400);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("`watermark`"), "{message}");
}

/// Acceptance 15.
#[tokio::test(flavor = "multi_thread")]
async fn byteplus_video() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_video").await;
    let params = json!({"failed_job_billing": "free"});
    let (group, _) = intl.deploy_with("byteplus", SEEDANCE, ARK, &params).await;
    intl.upstream
        .queue(Reply::json(200, &json!({"id": "cgt-1"})));
    let done = json!({
        "id": "cgt-1", "status": "succeeded", "model": SEEDANCE,
        "content": {"video_url": "https://ark.example.test/a.mp4"},
        "resolution": "720p", "ratio": "16:9", "duration": 5
    });
    intl.upstream.queue(Reply::json(200, &done));
    let body = json!({"model": group, "prompt": "a fox", "seconds": "5", "size": "1280x720"});
    let answer = intl.call(Key::Soft, "/v1/videos", &body).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let path = format!("/v1/videos/{}", id_of(&answer.json()));
    let deadline = Instant::now() + SETTLE;
    loop {
        let video = intl.read(&intl.soft, &path).await;
        if video["status"] == "completed" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the video is not finished: {video}\n{}",
            intl.server.output_text()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Five seconds at 0.1512.
    assert_eq!(intl.settled(&answer).await, dollars("0.756"));

    let sent = intl.upstream.requests();
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/api/v3/contents/generations/tasks")
    );
    assert_eq!(
        sent[0].json(),
        json!({
            "model": SEEDANCE, "content": [{"type": "text", "text": "a fox"}],
            "ratio": "16:9", "resolution": "720p", "duration": 5
        })
    );
    for poll in &sent[1..] {
        assert_eq!(
            (poll.method.as_str(), poll.path.as_str()),
            ("GET", "/api/v3/contents/generations/tasks/cgt-1")
        );
    }
}

/// Acceptance 16 and 21: a hard budget refuses what has no upper bound. A Responses call that is
/// translated to Messages gets through although the vendor does not say that the limit of a
/// Messages call binds: a known fault that is recorded here as it is, not approved of.
#[tokio::test(flavor = "multi_thread")]
async fn hard_budget() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_budget").await;
    let seed = intl.deploy("byteplus", SEED, ARK).await;
    for (wire, path) in [
        (Wire::Chat, "/api/v3/chat/completions"),
        (Wire::Responses, "/api/v3/responses"),
    ] {
        let body = wire.request(&seed);
        let served = intl
            .served(Key::Hard, wire.reply(), wire.endpoint(), &body)
            .await;
        assert_eq!(served.sent.path, path);
        assert_eq!(served.cost, dollars("0.00125"), "{wire:?}");
    }
    let native = intl.deploy("dashscope", "qwen3.8-max", BAILIAN).await;
    // Neither vendor says that the limit of a Messages call binds, so a call without a hard budget
    // goes through on no bound at all. The usage the vendor reports for it, streamed or not, is
    // charged and is no overage. Without the early return of `exceeds` each of these calls raises
    // `contract_overage` and pauses its deployment.
    for (provider, group, cost) in [
        ("byteplus", &seed, "0.00125"),
        ("dashscope", &native, "0.005"),
    ] {
        let mut body = Wire::Messages.request(group);
        let error = intl.refused(Key::Hard, MESSAGES, &body, 402).await;
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.contains("output_cap_not_enforced"), "{message}");
        for stream in [false, true] {
            body["stream"] = json!(stream);
            let reply = if stream {
                Wire::Messages.stream()
            } else {
                Wire::Messages.reply()
            };
            let served = intl.served(Key::Soft, reply, MESSAGES, &body).await;
            let case = format!("{provider}, stream {stream}");
            assert_eq!(served.cost, dollars(cost), "{case}");
            assert_eq!(intl.overages().await, (0, 0), "{case}");
        }
    }

    let translated = intl.deploy("dashscope", "qwen3.7-max", BAILIAN).await;
    for (group, wire, path, cost) in [
        // 1,000 tokens at 2 and 500 at 6 dollars a million.
        (
            &native,
            Wire::Responses,
            "/compatible-mode/v1/responses",
            "0.005",
        ),
        // 1,000 tokens at 2.5 and 500 at 7.5.
        (
            &translated,
            Wire::Messages,
            "/apps/anthropic/v1/messages",
            "0.00625",
        ),
    ] {
        let body = Wire::Responses.request(group);
        let served = intl.served(Key::Hard, wire.reply(), RESPONSES, &body).await;
        assert_eq!(served.sent.path, path);
        assert_eq!(served.cost, dollars(cost), "{path}");
    }
    let mut body = Wire::Responses.request(&native);
    body["tools"] = json!([{"type": "web_search"}]);
    let error = intl.refused(Key::Hard, RESPONSES, &body, 402).await;
    assert_eq!(error["error"]["code"], "cost_unbounded", "{error}");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("server_tool_calls"), "{message}");
}

/// Acceptance 17 and 18.
#[tokio::test(flavor = "multi_thread")]
async fn responses_go_where_the_rules_say() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_rules").await;
    // What 1,000 tokens in and 500 out may cost; DeepSeek has a second price outside office hours.
    for (provider, base, model, wire, path, costs) in [
        (
            "dashscope",
            BAILIAN,
            "qwen3.8-max",
            Wire::Responses,
            "/compatible-mode/v1/responses",
            &["0.005"][..],
        ),
        (
            "dashscope",
            BAILIAN,
            "qwen3.7-max",
            Wire::Messages,
            "/apps/anthropic/v1/messages",
            &["0.00625"],
        ),
        (
            "tencent",
            TOKENHUB,
            "glm-5.4",
            Wire::Responses,
            "/v1/responses",
            &["0.0036"],
        ),
        (
            "tencent",
            TOKENHUB,
            "deepseek/deepseek-flash",
            Wire::Responses,
            "/v1/responses",
            &["0.0009", "0.00045"],
        ),
        (
            "tencent",
            TOKENHUB,
            "kimi-k3",
            Wire::Messages,
            "/v1/messages",
            &["0.0105"],
        ),
        (
            "tencent",
            TOKENHUB,
            "deepseek/deepseek-v4-pro",
            Wire::Messages,
            "/v1/messages",
            &["0.0033", "0.00165"],
        ),
    ] {
        let group = intl.deploy(provider, model, base).await;
        let body = Wire::Responses.request(&group);
        let served = intl.served(Key::Soft, wire.reply(), RESPONSES, &body).await;
        assert_eq!(served.sent.path, path, "{model}");
        assert_eq!(served.sent.json()["model"], model);
        assert_eq!(caps(&served.sent), [(wire.cap(), 64)], "{model}");
        let costs: Vec<Decimal> = costs.iter().map(|cost| dollars(cost)).collect();
        assert!(costs.contains(&served.cost), "{model}: {}", served.cost);
        // The client gets a Responses answer, whichever format the upstream spoke.
        let answer = served.answer.json();
        assert_eq!(answer["object"], "response", "{model}");
        assert_eq!(answer["output"][0]["content"][0]["text"], "ok", "{model}");
    }
}

/// Acceptance 19: the fields a request could carry while Responses was translated.
#[tokio::test(flavor = "multi_thread")]
async fn responses_fields_still_pass() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_fields").await;
    let fields = [
        ("include", json!(["reasoning.encrypted_content"])),
        ("truncation", json!("auto")),
        ("prompt_cache_key", json!("key-1")),
        ("user", json!("someone")),
        ("metadata", json!({"trace": "t-1"})),
        ("stream_options", json!({"include_obfuscation": false})),
    ];
    for (provider, base, model, path) in [
        (
            "dashscope",
            BAILIAN,
            "qwen3.8-max",
            "/compatible-mode/v1/responses",
        ),
        ("tencent", TOKENHUB, "glm-5.3", "/v1/responses"),
    ] {
        let group = intl.deploy(provider, model, base).await;
        let mut body = Wire::Responses.request(&group);
        for (field, value) in &fields {
            body[*field] = value.clone();
        }
        let served = intl
            .served(Key::Soft, Wire::Responses.reply(), RESPONSES, &body)
            .await;
        assert_eq!(served.sent.path, path, "{model}");
        let sent = served.sent.json();
        for (field, value) in &fields {
            assert_eq!(&sent[*field], value, "{model}: {field}");
        }
    }
}

/// Acceptance 20: an address of its own keeps a deployment off the new default host. The upstream
/// stands for the former host, which this machine cannot serve under its name.
#[tokio::test(flavor = "multi_thread")]
async fn old_tencent_host_still_works() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_old_host").await;
    let (group, id) = intl
        .deploy_with("tencent", "glm-5.3", TOKENHUB, &json!({}))
        .await;
    let body = Wire::Responses.request(&group);
    let served = intl
        .served(Key::Soft, Wire::Responses.reply(), RESPONSES, &body)
        .await;
    assert_eq!(served.sent.path, "/v1/responses");
    // 1,000 tokens at 1.4 and 500 at 4.4 dollars a million.
    assert_eq!(served.cost, dollars("0.0036"));
    let stored = intl
        .read(MASTER, &format!("/admin/v1/deployments/{id}"))
        .await;
    assert_eq!(stored["endpoint"], intl.endpoint(TOKENHUB));
}

/// Acceptance 23 and 24.
#[tokio::test(flavor = "multi_thread")]
async fn embeddings() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_embeddings").await;
    // The catalog has no embedding model of this vendor.
    let price = json!({"input_cost_per_token": 0.000_001});
    intl.set_price("dashscope/text-embedding-v4", &price).await;
    let vectors = || {
        Reply::json(
            200,
            &json!({
                "object": "list", "model": "m",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.5, 0.25]}],
                "usage": {"prompt_tokens": 1000, "total_tokens": 1000}
            }),
        )
    };
    let group = intl.deploy("dashscope", "text-embedding-v4", BAILIAN).await;
    let body = json!({"model": group, "input": "hi"});
    let served = intl.served(Key::Soft, vectors(), EMBEDDINGS, &body).await;
    assert_eq!(served.sent.path, "/compatible-mode/v1/embeddings");
    assert_eq!(served.cost, dollars("0.001"));

    let model = "kinfra-text-embedding-0.6b";
    let group = intl.deploy("tencent", model, TOKENHUB).await;
    let body = |field: &str, value: Value| json!({"model": group, "input": "hi", field: value});
    let float = body("encoding_format", json!("float"));
    let served = intl.served(Key::Soft, vectors(), EMBEDDINGS, &float).await;
    assert_eq!(served.sent.path, "/v1/embeddings");
    assert_eq!(served.sent.json()["model"], model);
    assert_eq!(served.sent.json()["encoding_format"], "float");
    // 1,000 tokens at 0.07 dollars a million.
    assert_eq!(served.cost, dollars("0.00007"));
    for refused in [
        body("encoding_format", json!("base64")),
        body("dimensions", json!(256)),
    ] {
        let error = intl.refused(Key::Soft, EMBEDDINGS, &refused, 400).await;
        assert_eq!(error["error"]["code"], "upstream_bad_request", "{error}");
    }
}

/// Acceptance 25.
#[tokio::test(flavor = "multi_thread")]
async fn translation_models_use_chat() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_translation").await;
    let group = intl.deploy("tencent", "hy-mt3-pro", TOKENHUB).await;
    for wire in [Wire::Messages, Wire::Responses] {
        let body = wire.request(&group);
        let served = intl
            .served(Key::Soft, Wire::Chat.reply(), wire.endpoint(), &body)
            .await;
        assert_eq!(served.sent.path, "/v1/chat/completions", "{wire:?}");
        assert_eq!(caps(&served.sent), [("max_tokens", 64)], "{wire:?}");
        // 1,000 tokens at 0.074 and 500 at 0.295 dollars a million.
        assert_eq!(served.cost, dollars("0.0002215"), "{wire:?}");
    }
}

/// Acceptance 26, the part of it a call decides.
#[tokio::test(flavor = "multi_thread")]
async fn cache_writes_and_long_prompts() {
    let _heavy = heavy_slot();
    let intl = Intl::open("e2e_intl_cache_writes").await;
    let written = |five_minutes: u64, an_hour: u64| {
        json!({
            "input_tokens": 0, "output_tokens": 0,
            "cache_creation_input_tokens": five_minutes + an_hour,
            "cache_creation": {
                "ephemeral_5m_input_tokens": five_minutes, "ephemeral_1h_input_tokens": an_hour
            }
        })
    };
    let kimi = intl.deploy("tencent", "kimi-k3", TOKENHUB).await;
    let minimax = intl.deploy("tencent", "minimax-m3", TOKENHUB).await;
    for (group, usage, cost) in [
        // 3 dollars a million for five minutes and 6 for an hour.
        (&kimi, written(1000, 0), "0.003"),
        (&kimi, written(0, 1000), "0.006"),
        // 0.6 dollars a million above 512,000 tokens, 0.3 below.
        (
            &minimax,
            json!({"input_tokens": 600_000, "output_tokens": 0}),
            "0.36",
        ),
    ] {
        let reply = Wire::Messages.reply_with(&usage);
        let body = Wire::Messages.request(group);
        let served = intl.served(Key::Soft, reply, MESSAGES, &body).await;
        assert_eq!(served.sent.path, "/v1/messages");
        assert_eq!(served.cost, dollars(cost), "{usage}");
    }
}

/// Acceptance 27: a gateway keeps the prices its database goes by, and a new release adds its own
/// for an administrator to activate.
#[tokio::test(flavor = "multi_thread")]
async fn prices_need_activation() {
    const CASE: &str = "e2e_intl_activation";
    let _heavy = heavy_slot();
    let fx = Fixture::new(CASE);
    let mut entries = embedded_entries().unwrap();
    entries.retain(|model, _| !model.starts_with("byteplus/"));
    let former = serde_json::to_vec(&entries).unwrap();
    let pools = PgPools::connect(&pools_config(&fx.db, test_pool_sizes()))
        .await
        .unwrap();
    PgCatalogStore::new(&pools, Arc::new(UlidGen))
        .upsert_embedded(
            DocKind::PriceCatalog,
            &former,
            &parse_document(&former).unwrap(),
            &[],
        )
        .await
        .unwrap();
    pools.close().await.unwrap();

    let intl = Intl::over(fx, CASE).await;
    let group = intl.deploy("byteplus", SEED, ARK).await;
    let body = Wire::Chat.request(&group);
    let error = intl.refused(Key::Soft, CHAT, &body, 402).await;
    assert_eq!(error["error"]["code"], "cost_unbounded", "{error}");

    let versions = intl
        .read(MASTER, "/admin/v1/catalog-versions?doc_kind=price_catalog")
        .await;
    let versions = versions["items"].as_array().unwrap();
    let entry_count = |version: &Value| version["entry_count"].as_u64().unwrap();
    let active = versions
        .iter()
        .find(|version| version["is_active"] == true)
        .unwrap();
    let newer: Vec<&Value> = versions
        .iter()
        .filter(|version| entry_count(version) > entry_count(active))
        .collect();
    assert_eq!(newer.len(), 1, "the catalog of this release: {versions:?}");
    let activate = format!("catalog-versions/{}/activate", id_of(newer[0]));
    intl.manage(&activate, &json!({"doc_kind": "price_catalog"}))
        .await;
    intl.wait_until_applied().await;
    let served = intl
        .served(Key::Soft, Wire::Chat.reply(), CHAT, &body)
        .await;
    assert_eq!(served.sent.path, "/api/v3/chat/completions");
    assert_eq!(served.cost, dollars("0.00125"));
}
