//! WebSocket `/v1/responses` as a Session of Responses calls (plan P4 Task 11; design §8.18.4.3).
//! D2 exception (plan OD-8): the upstream is the typed `ResponsesProvider` stub, whose streams
//! the cases script to drive this repository's state, settlement and control flow; it imitates
//! no provider's bytes.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use litellm_app::auth::Credentials;
use litellm_app::error::AppError;
use litellm_app::session::{
    ClientSocket, SessionEnd, SessionInbound, SessionSummary, WsResponsesConfig,
    WsResponsesEndpoint,
};
use litellm_domain::ids::RequestId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_domain::session::limits::LimitHit;
use litellm_infra_postgres::audit::PgAuditSink;
use litellm_ports::provider::UpstreamError;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use litellm_test_suite::wait;

use crate::app::admission::e2e::{Setup, policy, rates};
use crate::app::inference::rig::{Edit, Scripted, binding};
use crate::app::responses::{
    MODEL, World, count_rows, row, stream_of, world, world_setup, world_with,
};
use crate::support::bounded;

struct Session {
    task: JoinHandle<Result<SessionSummary, AppError>>,
    request: RequestId,
    to_gateway: Option<mpsc::Sender<Bytes>>,
    from_gateway: mpsc::Receiver<Bytes>,
    /// The gateway's shutdown signal of this session.
    cancel: CancellationToken,
}

fn start(w: &World, query: &[(&str, &str)]) -> Session {
    start_with(w, query, WsResponsesConfig::default(), |_| {})
}

fn start_with(
    w: &World,
    query: &[(&str, &str)],
    cfg: WsResponsesConfig,
    edit: impl FnOnce(&mut SessionInbound),
) -> Session {
    let mut inbound = w.rig.session_inbound(query);
    edit(&mut inbound);
    let request = inbound.request_id;
    let cancel = inbound.cancel.clone();
    let endpoint = WsResponsesEndpoint::new(
        Arc::clone(&w.rig.svc),
        cfg,
        Arc::new(PgAuditSink::new(w.rig.pools())),
    );
    let (to_gateway, incoming) = mpsc::channel(64);
    let (outgoing, from_gateway) = mpsc::channel(256);
    let task = tokio::spawn(async move {
        endpoint
            .run(inbound, ClientSocket { incoming, outgoing })
            .await
    });
    Session {
        task,
        request,
        to_gateway: Some(to_gateway),
        from_gateway,
        cancel,
    }
}

impl Session {
    async fn send(&self, frame: Value) {
        self.to_gateway
            .as_ref()
            .expect("the client is connected")
            .send(Bytes::from(frame.to_string()))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let frame = tokio::time::timeout(Duration::from_secs(20), self.from_gateway.recv())
            .await
            .expect("a frame arrived in time")
            .expect("the gateway kept the socket open");
        serde_json::from_slice(&frame).unwrap()
    }

    /// The events of one turn: up to and including the first of type `last` or `error`.
    async fn turn(&mut self) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let event = self.next().await;
            let kind = event["type"].as_str().unwrap_or_default().to_owned();
            seen.push(event);
            if kind == "response.completed" || kind == "error" {
                return seen;
            }
        }
    }

    async fn finished(&mut self) -> Result<SessionSummary, AppError> {
        self.to_gateway.take();
        tokio::time::timeout(Duration::from_secs(20), &mut self.task)
            .await
            .expect("the session ended in time")
            .expect("the session task did not panic")
    }
}

fn create(extra: Value) -> Value {
    let mut frame = json!({"type": "response.create", "model": MODEL, "input": "hi"});
    for (name, value) in extra.as_object().cloned().unwrap_or_default() {
        frame[name] = value;
    }
    frame
}

fn completed_id(events: &[Value]) -> String {
    let last = events.last().expect("the turn produced events");
    assert_eq!(last["type"], "response.completed", "{events:?}");
    last["response"]["id"].as_str().unwrap().to_owned()
}

async fn audit_rows(w: &World, request: RequestId) -> Vec<(String, String, Value)> {
    sqlx::query!(
        r#"SELECT action, target_kind, details FROM audit_log WHERE target_id = $1"#,
        request.to_string()
    )
    .fetch_all(w.rig.pg())
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.action, row.target_kind, row.details))
    .collect()
}

async fn ledger_rows(w: &World) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM billing_operations"#)
        .fetch_one(w.rig.pg())
        .await
        .unwrap()
}

#[test]
fn ws_responses_config_accepts_only_60_to_7200_seconds() {
    let idle = Duration::from_secs(60);
    for (seconds, accepted) in [
        (59, false),
        (60, true),
        (3600, true),
        (7200, true),
        (7201, false),
    ] {
        assert_eq!(
            WsResponsesConfig::new(Duration::from_secs(seconds), idle).is_some(),
            accepted,
            "{seconds}"
        );
    }
    assert!(WsResponsesConfig::new(Duration::from_secs(3600), Duration::ZERO).is_none());
}

#[tokio::test]
async fn ws_responses_model_fixed_by_first_frame() {
    bounded(async {
        let w = world("ws_resp_model").await;
        w.rig
            .stub_responses
            .script(stream_of("one", &w.rig.stub_responses.usage));
        w.rig
            .stub_responses
            .script(stream_of("two", &w.rig.stub_responses.usage));
        let mut session = start(&w, &[]);
        session.send(create(json!({}))).await;
        completed_id(&session.turn().await);

        session
            .send(create(json!({"model": "somewhere-else"})))
            .await;
        let refused = session.next().await;
        assert_eq!(refused["type"], "error");
        assert_eq!(refused["error"]["code"], "model_change_not_allowed");

        let mut keeps = create(json!({}));
        keeps.as_object_mut().unwrap().remove("model");
        session.send(keeps).await;
        completed_id(&session.turn().await);

        assert_eq!(
            w.rig.stub_responses.requests().len(),
            2,
            "the refused frame reached no upstream"
        );
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::ClientClosed);
        assert_eq!(summary.turns, 2);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_model_from_the_query_takes_the_permit_before_any_frame() {
    bounded(async {
        let setup = Setup {
            team_policy: Some(policy(None, Some(rates(None, None, Some(5))))),
            ..Setup::default()
        };
        let w = world_setup("ws_resp_query_model", setup).await;
        w.rig
            .stub_responses
            .script(stream_of("one", &w.rig.stub_responses.usage));
        let scope = w.rig.stack.team_scope();
        assert!(
            w.rig.stack.permits(&scope).await.is_empty(),
            "no permit is held before the session opens"
        );
        let mut session = start(&w, &[("model", MODEL)]);
        let (stack, scope_ref) = (&w.rig.stack, &scope);
        wait::until(
            "the session to hold its permit before any frame",
            Duration::from_secs(10),
            move || async move { stack.permits(scope_ref).await.len() == 1 },
        )
        .await;
        assert_eq!(
            w.rig.stub_responses.requests().len(),
            0,
            "the permit was taken with no frame sent and no upstream called"
        );
        let mut frame = create(json!({}));
        frame.as_object_mut().unwrap().remove("model");
        session.send(frame).await;
        completed_id(&session.turn().await);
        assert_eq!(
            w.rig.stack.permits(&scope).await.len(),
            1,
            "the turn ran under the one session permit, it took no second one"
        );
        session.finished().await.unwrap();
        wait::until(
            "the permit to be released when the session ends",
            Duration::from_secs(5),
            move || async move { stack.permits(scope_ref).await.is_empty() },
        )
        .await;
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_rejected_frame_writes_zero_amount_audit_row_and_no_ledger_row() {
    bounded(async {
        let w = world_with("ws_resp_reject", vec![binding(Edit::Reject)]).await;
        let mut session = start(&w, &[]);
        session.send(create(json!({}))).await;
        let events = session.turn().await;
        let refusal = events.last().unwrap();
        assert_eq!(refusal["type"], "error", "{events:?}");

        let rows = audit_rows(&w, session.request).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        let (action, target_kind, details) = &rows[0];
        assert_eq!(action, "ws_frame_rejected");
        assert_eq!(target_kind, "response_session");
        assert_eq!(details["frame_index"], 0);
        assert_eq!(details["amount"], "0");
        assert!(details["request_id"].is_string());
        assert_ne!(details["request_id"], session.request.to_string());

        assert_eq!(
            ledger_rows(&w).await,
            0,
            "a rejected frame leaves no ledger row"
        );
        assert_eq!(
            w.rig.stub_responses.requests().len(),
            0,
            "no upstream was called"
        );
        session.finished().await.unwrap();
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_frames_that_are_not_one_response_create_are_refused_without_a_call() {
    bounded(async {
        let w = world("ws_resp_shapes").await;
        let mut session = start(&w, &[]);
        let repeated = r#"{"type":"response.create","model":"resp-model","input":"a","input":"b"}"#;
        for (frame, code) in [
            (json!({"type": "response.cancel"}), "unknown_event_type"),
            (json!([1, 2]), "invalid_event"),
            (
                json!({"type": "response.create", "input": "hi"}),
                "invalid_request_error",
            ),
        ] {
            session.send(frame).await;
            let refused = session.next().await;
            assert_eq!(refused["error"]["code"], code, "{refused}");
        }
        session
            .to_gateway
            .as_ref()
            .unwrap()
            .send(Bytes::from(repeated))
            .await
            .unwrap();
        let refused = session.next().await;
        assert_eq!(
            refused["error"]["code"], "invalid_request_error",
            "a repeated key"
        );
        assert_eq!(w.rig.stub_responses.requests().len(), 0);
        assert_eq!(ledger_rows(&w).await, 0);
        session.finished().await.unwrap();
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_concurrent_response_create_is_error_event() {
    bounded(async {
        let w = world("ws_resp_active").await;
        let mut steps = vec![Scripted::Pause(Duration::from_millis(1500))];
        steps.extend(stream_of("one", &w.rig.stub_responses.usage));
        w.rig.stub_responses.script(steps);
        let mut session = start(&w, &[]);
        session.send(create(json!({}))).await;
        session.send(create(json!({"input": "again"}))).await;
        let refused = session.next().await;
        assert_eq!(refused["type"], "error");
        assert_eq!(
            refused["error"]["code"],
            "conversation_already_has_active_response"
        );
        completed_id(&session.turn().await);
        assert_eq!(
            w.rig.stub_responses.requests().len(),
            1,
            "only the first frame was sent upstream"
        );
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::ClientClosed);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_each_frame_settles_independently_and_stores_with_previous_response_id() {
    bounded(async {
        let w = world("ws_resp_turns").await;
        for text in ["one", "two"] {
            w.rig
                .stub_responses
                .script(stream_of(text, &w.rig.stub_responses.usage));
        }
        let mut session = start(&w, &[]);
        session.send(create(json!({"store": true}))).await;
        let first = completed_id(&session.turn().await);
        session
            .send(create(
                json!({"input": "next", "previous_response_id": first}),
            ))
            .await;
        let second = completed_id(&session.turn().await);
        assert_ne!(first, second);

        let settled = sqlx::query!(
            r#"SELECT count(*) AS "operations!", count(DISTINCT request_id) AS "requests!",
                      count(*) FILTER (WHERE state = 'settled') AS "settled!"
                 FROM billing_operations"#
        )
        .fetch_one(w.rig.pg())
        .await
        .unwrap();
        assert_eq!(
            (settled.operations, settled.requests, settled.settled),
            (2, 2, 2),
            "each frame is its own settled call"
        );
        assert_eq!(count_rows(&w.rig).await, 2);
        let stored = row(&w.rig, &second.parse().unwrap()).await.unwrap();
        assert_eq!(
            stored.previous_response.map(|id| id.to_string()),
            Some(first),
            "the second frame continues the first"
        );
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.turns, 2);
        w.rig.close().await;
    })
    .await;
}

fn not_a_key(inbound: &mut SessionInbound) {
    inbound.creds = Some(Credentials::Bearer(SecretValue::new("sk-not-a-key")));
}

#[tokio::test]
async fn ws_responses_session_whose_key_does_not_authenticate_is_refused_with_a_401_event() {
    bounded(async {
        let w = world("ws_resp_bad_key").await;
        let mut session = start_with(&w, &[], WsResponsesConfig::default(), not_a_key);
        let refused = session.next().await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["status"], 401);
        assert_eq!(refused["error"]["code"], "invalid_api_key");
        let error = session
            .finished()
            .await
            .expect_err("the session never opens");
        assert!(matches!(error, AppError::Auth(_)), "{error:?}");

        let mut gone = start_with(&w, &[], WsResponsesConfig::default(), not_a_key);
        gone.from_gateway.close();
        let error = gone.finished().await.expect_err("the session never opens");
        assert!(
            matches!(error, AppError::Auth(_)),
            "a client gone before the refusal still ends the session: {error:?}"
        );
        assert_eq!(ledger_rows(&w).await, 0);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_query_model_that_does_not_exist_refuses_the_session_with_a_404_event() {
    bounded(async {
        let w = world("ws_resp_query_unknown").await;
        let mut session = start(&w, &[("model", "no-such-model")]);
        let refused = session.next().await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["status"], 404);
        assert_eq!(refused["error"]["code"], "model_not_found");
        let error = session
            .finished()
            .await
            .expect_err("the session never opens");
        assert!(matches!(error, AppError::ModelNotFound), "{error:?}");
        assert_eq!(w.rig.stub_responses.requests().len(), 0);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_first_frame_naming_an_unknown_model_is_rejected_and_audited() {
    bounded(async {
        let w = world("ws_resp_frame_unknown").await;
        let mut session = start(&w, &[]);
        session
            .send(create(json!({"model": "no-such-model"})))
            .await;
        let refused = session.next().await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["status"], 404);
        assert_eq!(refused["error"]["code"], "model_not_found");

        let rows = audit_rows(&w, session.request).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0, "ws_frame_rejected");
        assert_eq!(rows[0].2["reason"], "model_not_found");
        assert_eq!(rows[0].2["frame_index"], 0);
        assert_eq!(w.rig.stub_responses.requests().len(), 0);
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::ClientClosed);
        assert_eq!(summary.turns, 0);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_idle_session_ends_with_a_session_limit_event() {
    bounded(async {
        let w = world("ws_resp_idle").await;
        let cfg = WsResponsesConfig::new(Duration::from_secs(60), Duration::from_millis(300))
            .expect("a valid configuration");
        let mut session = start_with(&w, &[], cfg, |_| {});
        let ended = session.next().await;
        assert_eq!(ended["type"], "error", "{ended}");
        assert_eq!(ended["status"], 429);
        assert_eq!(ended["error"]["code"], "session_limit_reached");
        assert_eq!(ended["error"]["message"], LimitHit::Idle.message());
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::Limit(LimitHit::Idle));
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_session_tells_the_client_when_the_gateway_shuts_down() {
    bounded(async {
        let w = world("ws_resp_shutdown").await;
        let mut session = start(&w, &[]);
        session.cancel.cancel();
        let ended = session.next().await;
        assert_eq!(ended["type"], "error", "{ended}");
        assert_eq!(ended["status"], 503);
        assert_eq!(ended["error"]["type"], "server_error");
        assert_eq!(ended["error"]["code"], "gateway_shutdown");
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::Shutdown);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_turn_whose_upstream_fails_is_a_server_error_without_an_audit_row() {
    bounded(async {
        let w = world("ws_resp_upstream_fail").await;
        w.rig
            .stub_responses
            .script(vec![Scripted::Fail(UpstreamError {
                class: UpstreamErrorClass::Server,
                status: Some(500),
                provider_code: None,
                retry_after: None,
                sent: true,
            })]);
        let mut session = start(&w, &[]);
        session.send(create(json!({}))).await;
        let events = session.turn().await;
        let failed = events.last().unwrap();
        assert_eq!(failed["type"], "error", "{events:?}");
        assert_eq!(failed["status"], 500);
        assert_eq!(failed["error"]["type"], "server_error");
        assert!(
            audit_rows(&w, session.request).await.is_empty(),
            "a frame that reached the upstream is no refusal"
        );
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.turns, 0);
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_session_over_the_request_rate_is_refused_with_a_429_event() {
    bounded(async {
        let setup = Setup {
            team_policy: Some(policy(None, Some(rates(Some(1), None, None)))),
            ..Setup::default()
        };
        let w = world_setup("ws_resp_rpm", setup).await;
        crate::app::responses::create(&w.rig, crate::app::responses::ask("hi"))
            .await
            .expect("the first request of the minute is admitted");
        let mut session = start(&w, &[("model", MODEL)]);
        let refused = session.next().await;
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["status"], 429);
        assert_eq!(refused["error"]["code"], "rate_limit_exceeded");
        let error = session
            .finished()
            .await
            .expect_err("the session over the rate never opens");
        assert!(matches!(error, AppError::Admission(_)), "{error:?}");
        assert_eq!(
            ledger_rows(&w).await,
            1,
            "only the first request was billed"
        );
        w.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ws_responses_session_ends_when_the_client_no_longer_reads() {
    bounded(async {
        let w = world("ws_resp_reader_gone").await;
        let mut session = start(&w, &[]);
        session.from_gateway.close();
        session.send(json!({"type": "response.cancel"})).await;
        let summary = session.finished().await.unwrap();
        assert_eq!(summary.end, SessionEnd::ClientClosed);
        assert_eq!(summary.turns, 0);
        assert_eq!(w.rig.stub_responses.requests().len(), 0);
        w.rig.close().await;
    })
    .await;
}
