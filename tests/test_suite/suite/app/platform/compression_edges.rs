//! The compression settings' refusals and the text the planner reads from message content.

use std::time::Duration;

use litellm_app::platform::compression::{
    CompressionConfig, CompressionConfigError, content_to_text,
};
use serde_json::json;

#[test]
fn compression_settings_refuse_a_zero_trigger_lifetime_or_rerun_budget() {
    let ttl = Duration::from_secs(60);
    assert_eq!(
        CompressionConfig::new(0, None, ttl, 1),
        Err(CompressionConfigError::Trigger)
    );
    assert_eq!(
        CompressionConfig::new(100, Some(101), ttl, 1),
        Err(CompressionConfigError::Target)
    );
    assert_eq!(
        CompressionConfig::new(100, None, Duration::ZERO, 1),
        Err(CompressionConfigError::Ttl)
    );
    assert_eq!(
        CompressionConfig::new(100, None, ttl, 0),
        Err(CompressionConfigError::Reruns)
    );
    let config = CompressionConfig::new(100, Some(40), ttl, 2).unwrap();
    assert_eq!(
        (
            config.trigger(),
            config.target(),
            config.ttl(),
            config.max_reruns()
        ),
        (100, 40, ttl, 2)
    );
}

#[test]
fn content_text_reads_strings_text_blocks_and_nested_tool_results_in_order() {
    let content = json!([
        { "type": "text", "text": "first" },
        { "type": "image", "source": { "data": "AAAA" } },
        { "type": "tool_result", "tool_use_id": "t1",
          "content": [{ "type": "text", "text": "nested" }, "plain"] },
        { "type": "tool_use", "id": "t2", "input": { "q": "hidden" } },
        { "type": "text" },
        42,
        "last",
    ]);
    assert_eq!(content_to_text(&content), "first nested plain  last");
}

#[test]
fn content_text_of_a_tool_result_without_content_or_a_non_text_value_is_empty() {
    assert_eq!(
        content_to_text(&json!({ "type": "tool_result", "tool_use_id": "t1" })),
        ""
    );
    assert_eq!(content_to_text(&json!(null)), "");
    assert_eq!(content_to_text(&json!(true)), "");
}
