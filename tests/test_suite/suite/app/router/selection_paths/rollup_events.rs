//! The rollup consumer reads a usage event the log carries as plain JSON like a typed one, and a
//! usage event without LLM detail is not a turn (design §8.24.7).

use std::sync::PoisonError;

use litellm_app::integrations::InternalConsumer;
use litellm_app::router::smart::rollup::{SmartRollupConsumer, turn_of};
use litellm_domain::ids::ModelGroupId;
use litellm_domain::integrations::EventBody;
use litellm_domain::resource::ResourceRef;
use litellm_domain::usage::detail::UsageDetail;
use ulid::Ulid;

use crate::app::router::smart_rollup_consumer::{Recording, usage_event, wrapped};

#[tokio::test]
async fn a_usage_event_sent_as_plain_json_is_folded_and_one_without_llm_detail_is_no_turn() {
    let mut operation = usage_event();
    operation.detail = UsageDetail::Operation {
        resource: ResourceRef::ModelGroup(ModelGroupId::new(Ulid::new())),
        deployment: None,
        provider: None,
    };
    assert!(turn_of(&operation).is_none());

    let store = Recording::default();
    let consumer = SmartRollupConsumer::new(store.clone());
    let mut as_json = wrapped(usage_event());
    as_json.body = EventBody::Other(serde_json::to_value(usage_event()).unwrap());
    consumer.handle(&[as_json]).await.unwrap();

    let applied = store.applied.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(applied.len(), 1);
    assert_eq!(Some(applied[0].clone()), turn_of(&usage_event()));
}
