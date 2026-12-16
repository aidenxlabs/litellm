//! The defaults of `CallEndpoint` that an endpoint keeps when it does not override them (design
//! §7.2, §7.5, D46): an endpoint that does not divide serves its request whole, one without a
//! bridge or a prefill continues nothing, and a response body is never printed into a log.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use futures_util::StreamExt;
use litellm_app::bridge::b1::JsonAnswer;
use litellm_app::bridge::b7::{IdRestore, ReplyCx, StreamFault};
use litellm_app::bridge::{Bridge, BridgeCx, EffortTable, ModelCaps};
use litellm_app::inference::{
    CallEndpoint, Carried, ChatEndpoint, Echo, EmbeddingsEndpoint, Join, MessagesEndpoint,
    PreparedMeta, ResponseBody, ResponsesEndpoint, Seam, Terminal,
};
use litellm_domain::controls::MockControls;
use litellm_domain::cost::bound::UpperBound;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{CatalogVersionId, ModelGroupId, OperationId, ResponseId};
use litellm_domain::money::Money;
use litellm_domain::router::policy::UnsupportedPolicy;
use litellm_domain::usage::Usage;
use litellm_protocol::{chat, messages, responses};
use rust_decimal::Decimal;
use serde_json::json;
use ulid::Ulid;

use super::rig::Rig;
use crate::app::admission::e2e::Setup;
use crate::support::bounded;

fn chat_request() -> chat::Request {
    serde_json::from_value(json!({
        "model": "gpt-4o", "messages": [{ "role": "user", "content": "hi" }],
    }))
    .unwrap()
}

fn chat_answer() -> chat::Response {
    ChatEndpoint::mock_response(
        &chat_request(),
        "gpt-4o",
        &MockControls::default(),
        "chatcmpl-1",
        0,
    )
    .unwrap()
}

#[test]
fn a_response_body_prints_its_variant_and_never_the_answer() {
    let complete = ResponseBody::<ChatEndpoint>::Complete(chat_answer());
    assert_eq!(format!("{complete:?}"), "ResponseBody::Complete(..)");
    let stream =
        ResponseBody::<ChatEndpoint>::Stream(futures_util::stream::empty::<bytes::Bytes>().boxed());
    assert_eq!(format!("{stream:?}"), "ResponseBody::Stream(..)");
}

#[test]
fn an_endpoint_that_does_not_divide_serves_its_request_whole() {
    let req = chat_request();
    assert!(ChatEndpoint::parts(&req, NonZeroU32::new(1)).is_empty());
    assert_eq!(
        serde_json::to_value(ChatEndpoint::part(&req, 0..1)).unwrap(),
        serde_json::to_value(&req).unwrap(),
        "the one part is the whole request"
    );
    assert!(ChatEndpoint::merge(vec![(0..1, chat_answer())]).is_none());
    assert!(ChatEndpoint::part_merge(2, 1, 16).is_none());
}

#[test]
fn a_chat_chunk_carries_no_terminal_response() {
    let chunks = ChatEndpoint::mock_chunks("gpt-4o", &MockControls::default(), "c-1", 0).unwrap();
    assert!(!chunks.is_empty());
    assert!(
        chunks
            .iter()
            .all(|chunk| ChatEndpoint::terminal_response(chunk).is_none())
    );
}

#[test]
fn an_endpoint_without_a_bridge_serves_none() {
    for bridge in [Bridge::B1, Bridge::B2, Bridge::B3, Bridge::B7a, Bridge::B9a] {
        assert!(!EmbeddingsEndpoint::serves_bridge(bridge), "{bridge:?}");
    }
}

#[test]
fn an_endpoint_without_a_prefill_continues_nothing_and_passes_its_chunks_through() {
    let req: responses::Request =
        serde_json::from_value(json!({ "model": "gpt-4o", "input": "hi" })).unwrap();
    assert!(ResponsesEndpoint::with_prefill(&req, "written so far").is_none());
    assert!(ResponsesEndpoint::text_chunk(None, "held").is_none());
    let chunks =
        ResponsesEndpoint::mock_chunks("gpt-4o", &MockControls::default(), "resp-1", 0).unwrap();
    assert!(!chunks.is_empty());
    let mut join = Join {
        seam: Seam::new(""),
        identity: None,
        prior: Carried::default(),
    };
    for chunk in chunks {
        assert!(!ResponsesEndpoint::ends_text(&chunk));
        let before = serde_json::to_value(&chunk).unwrap();
        let joined = ResponsesEndpoint::join(chunk, &mut join).unwrap();
        assert_eq!(serde_json::to_value(joined).unwrap(), before);
    }
}

fn bridge_cx(table: &EffortTable) -> BridgeCx<'_> {
    BridgeCx {
        target_model: "gpt-4o",
        target_model_caps: ModelCaps::default(),
        same_provider_family: false,
        unsupported: UnsupportedPolicy::Drop,
        catalog_max_output: None,
        effort_table: table,
    }
}

fn reply_cx<'a>(bridge: &'a BridgeCx<'a>, ids: &'a IdRestore) -> ReplyCx<'a> {
    ReplyCx {
        bridge,
        ids,
        created: 0,
        reasoning_requested: true,
        json_answer: JsonAnswer::default(),
    }
}

#[test]
fn chat_has_no_bridge_to_its_own_protocol() {
    let table = EffortTable::default();
    let cx = bridge_cx(&table);
    let ids = IdRestore::default();
    let reply = reply_cx(&cx, &ids);
    assert!(ChatEndpoint::to_chat(&chat_request(), &cx).is_none());
    assert!(ChatEndpoint::from_chat_response(chat_answer(), &reply).is_none());
    let chunks = futures_util::stream::empty::<Result<chat::Chunk, StreamFault>>().boxed();
    assert!(ChatEndpoint::from_chat_stream(chunks, &reply).is_none());
}

#[test]
fn messages_has_no_bridge_to_its_own_protocol() {
    let table = EffortTable::default();
    let cx = bridge_cx(&table);
    let ids = IdRestore::default();
    let reply = reply_cx(&cx, &ids);
    let req: messages::Request = serde_json::from_value(json!({
        "model": "claude", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }],
    }))
    .unwrap();
    assert!(MessagesEndpoint::to_messages(&req, &cx).is_none());
    let answer =
        MessagesEndpoint::mock_response(&req, "claude", &MockControls::default(), "msg_1", 0)
            .unwrap();
    assert!(MessagesEndpoint::from_messages_response(answer, &reply).is_none());
    let events =
        futures_util::stream::empty::<Result<messages::StreamEvent, StreamFault>>().boxed();
    assert!(MessagesEndpoint::from_messages_stream(events, &reply).is_none());
}

#[test]
fn responses_has_no_bridge_to_its_own_protocol() {
    let table = EffortTable::default();
    let cx = bridge_cx(&table);
    let ids = IdRestore::default();
    let reply = reply_cx(&cx, &ids);
    let req: responses::Request =
        serde_json::from_value(json!({ "model": "gpt-4o", "input": "hi" })).unwrap();
    assert!(ResponsesEndpoint::to_responses(&req, &cx).is_none());
    let answer =
        ResponsesEndpoint::mock_response(&req, "gpt-4o", &MockControls::default(), "resp_1", 0)
            .unwrap();
    assert!(ResponsesEndpoint::from_responses_response(answer, &reply).is_none());
    let events =
        futures_util::stream::empty::<Result<responses::StreamEvent, StreamFault>>().boxed();
    assert!(ResponsesEndpoint::from_responses_stream(events, &reply).is_none());
}

#[test]
fn an_endpoint_settled_on_what_its_adapter_reports_keeps_that_usage_at_the_bound() {
    let usage = Usage {
        input_uncached: 7,
        output_text: 3,
        ..Usage::default()
    };
    let bound = UpperBound {
        amount: Money::new(Decimal::new(1, 2)),
        units: BTreeMap::new(),
        price_version: PriceVersion {
            catalog: CatalogVersionId::new(Ulid::new()),
            overrides: OverridesRevision(0),
        },
    };
    assert!(!ChatEndpoint::settles_at_bound(&usage));
    let kept = ChatEndpoint::at_bound(usage, &bound);
    assert_eq!((kept.input_uncached, kept.output_text), (7, 3));
}

fn stateless_meta() -> PreparedMeta {
    PreparedMeta {
        response_id: ResponseId::from_ulid(Ulid::new()),
        created_at: jiff::Timestamp::UNIX_EPOCH,
        parent: None,
        echo: Echo {
            store: false,
            metadata: None,
            previous_response_id: None,
        },
        store: None,
        conversation: None,
        background: None,
        run: None,
    }
}

#[test]
fn a_stateless_endpoint_queues_nothing_and_leaves_its_chunks_as_they_are() {
    let meta = stateless_meta();
    assert!(ChatEndpoint::queued(&chat_request(), &meta).is_none());
    let chunks = ChatEndpoint::mock_chunks("gpt-4o", &MockControls::default(), "c-1", 0).unwrap();
    assert!(!chunks.is_empty());
    for mut chunk in chunks {
        let before = serde_json::to_value(&chunk).unwrap();
        ChatEndpoint::restamp_chunk(&mut chunk, &meta);
        assert_eq!(serde_json::to_value(&chunk).unwrap(), before);
        assert!(
            ChatEndpoint::chunk_from_data(&before.to_string()).is_none(),
            "only an endpoint that stores its Response reads a chunk back"
        );
    }
}

#[tokio::test]
async fn a_stateless_endpoint_writes_nothing_with_its_settlement() {
    bounded(async {
        let rig = Rig::open("defaults_settle_effects", Setup::default()).await;
        let svc = rig.services();
        let meta = stateless_meta();
        let resp = chat_answer();
        let usage = Usage::default();
        let effects = ChatEndpoint::settle_effects(
            &*svc,
            &meta,
            Terminal {
                resp: &resp,
                op: OperationId::new(Ulid::new()),
                deployment: None,
                group: ModelGroupId::new(Ulid::new()),
                usage: &usage,
            },
        )
        .await
        .unwrap();
        assert!(effects.is_empty());
        rig.close().await;
    })
    .await;
}
