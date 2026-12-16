//! User ruling 155: the generated management API types hold every `format: password` field as
//! `litellm_client::Secret`, so `{:?}` of a body or an answer never shows the secret, while the
//! JSON on the wire stays exactly what the gateway documents.

use litellm_client::Secret;
use litellm_client::admin::generated::{
    AgentBody, BootstrapBody, CliLoginKeyReply, CredentialCreateBody, CredentialPatchBody,
    DeploymentDraftBody, IssuedSecret, McpKeyBody, McpServerBody, McpVariablesBody, PasswordBody,
    PlaygroundKeyReply, ScimTokenIssued,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const CANARY: &str = "sk-canary-7f3d91";
const REDACTED: &str = "[REDACTED]";

/// Decodes `wire` as `T`, checks that neither `{:?}` nor `{:#?}` shows the canary, and that
/// encoding the value again gives back the same JSON.
fn assert_redacted_and_unchanged_on_the_wire<T: DeserializeOwned + Serialize + std::fmt::Debug>(
    wire: Value,
) {
    let name = std::any::type_name::<T>();
    let typed: T = serde_json::from_value(wire.clone()).unwrap();
    for debug in [format!("{typed:?}"), format!("{typed:#?}")] {
        assert!(!debug.contains(CANARY), "{name} shows a secret: {debug}");
        assert!(debug.contains(REDACTED), "{name} is not redacted: {debug}");
    }
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire, "{name}");
}

#[test]
fn secret_debug_is_redacted_and_the_wire_value_is_the_plain_string_or_object() {
    let text: Secret = serde_json::from_value(json!(CANARY)).unwrap();
    assert_eq!(format!("{text:?}"), REDACTED);
    assert_eq!(text.expose(), CANARY);
    assert_eq!(serde_json::to_value(&text).unwrap(), json!(CANARY));

    let document = json!({"api_key": CANARY, "region": "us-east-1"});
    let object: Secret<serde_json::Map<String, Value>> =
        serde_json::from_value(document.clone()).unwrap();
    assert_eq!(format!("{object:?}"), REDACTED);
    assert_eq!(serde_json::to_value(&object).unwrap(), document);
    assert_eq!(
        Secret::new(CANARY.to_owned()).into_inner(),
        CANARY,
        "the value is kept as given"
    );
}

#[test]
fn a_secret_decodes_only_from_its_documented_json_type() {
    assert_eq!(
        serde_json::from_value::<Secret>(json!({"k": CANARY}))
            .unwrap_err()
            .classify(),
        serde_json::error::Category::Data
    );
    assert_eq!(
        serde_json::from_value::<Secret<serde_json::Map<String, Value>>>(json!(CANARY))
            .unwrap_err()
            .classify(),
        serde_json::error::Category::Data
    );
}

#[test]
fn request_bodies_with_passwords_never_show_them_in_debug() {
    assert_redacted_and_unchanged_on_the_wire::<BootstrapBody>(
        json!({"email": "admin@example.com", "password": CANARY}),
    );
    assert_redacted_and_unchanged_on_the_wire::<PasswordBody>(
        json!({"current_password": CANARY, "new_password": format!("{CANARY}-new")}),
    );
}

#[test]
fn issued_keys_and_tokens_never_show_the_secret_in_debug() {
    assert_redacted_and_unchanged_on_the_wire::<IssuedSecret>(
        json!({"key_id": "key_1", "secret": CANARY}),
    );
    assert_redacted_and_unchanged_on_the_wire::<PlaygroundKeyReply>(json!({
        "key_id": "key_2",
        "secret": CANARY,
        "expires_at": "2026-12-07T00:00:00Z"
    }));
    assert_redacted_and_unchanged_on_the_wire::<CliLoginKeyReply>(json!({
        "key_id": "key_3",
        "secret": CANARY,
        "expires_at": "2026-12-07T00:00:00Z",
        "scopes": ["inference"],
        "replaced_key_ids": ["key_0"]
    }));
    assert_redacted_and_unchanged_on_the_wire::<ScimTokenIssued>(json!({
        "id": "scim_1",
        "token": CANARY,
        "prefix": "scim_",
        "expires_at": "2026-12-07T00:00:00Z"
    }));
}

#[test]
fn credential_material_in_bodies_never_shows_in_debug() {
    assert_redacted_and_unchanged_on_the_wire::<DeploymentDraftBody>(json!({
        "provider": "openai",
        "endpoint": {"api_base": "https://api.openai.com/v1"},
        "credential_secret": CANARY
    }));
    assert_redacted_and_unchanged_on_the_wire::<McpKeyBody>(json!({"key": CANARY}));
    assert_redacted_and_unchanged_on_the_wire::<McpVariablesBody>(
        json!({"values": {"GITHUB_TOKEN": CANARY}}),
    );
    assert_redacted_and_unchanged_on_the_wire::<CredentialCreateBody>(json!({
        "name": "openai-main",
        "kind": "api_key",
        "payload": {"api_key": CANARY}
    }));
    assert_redacted_and_unchanged_on_the_wire::<CredentialPatchBody>(
        json!({"payload": {"api_key": CANARY}}),
    );
}

// Coordinator ruling 2026-12-11: the static header values of an MCP server or an agent and the
// agent kill switch are masked on read, so the bodies that write them hold them as secrets.
#[test]
fn header_values_and_the_kill_switch_never_show_in_debug() {
    assert_redacted_and_unchanged_on_the_wire::<McpServerBody>(json!({
        "name": "github",
        "transport": "http",
        "auth": {"kind": "none"},
        "static_headers": {"Authorization": format!("Bearer {CANARY}")}
    }));
    assert_redacted_and_unchanged_on_the_wire::<AgentBody>(json!({
        "name": "researcher",
        "card": {"name": "researcher"},
        "backend_kind": "a2a",
        "static_headers": {"X-Api-Key": CANARY}
    }));
    assert_redacted_and_unchanged_on_the_wire::<AgentBody>(json!({
        "name": "researcher",
        "card": {"name": "researcher"},
        "backend_kind": "a2a",
        "kill_switch": {
            "url": "https://hooks.example.com/stop",
            "headers": {"Authorization": CANARY}
        }
    }));
}

// An absent optional secret stays absent on the wire, so a draft without a secret is sent as before.
#[test]
fn an_absent_optional_secret_is_not_sent() {
    let wire = json!({"provider": "openai", "endpoint": {}});
    let draft: DeploymentDraftBody = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&draft).unwrap(), wire);
}
