//! The conversions the generated management API types offer around their wrapped values: a
//! JSON-RPC body from one message or a batch, a JSON-RPC id from an integer and its text form, and
//! the transparent list and map answers to and from what they wrap.

use std::collections::HashMap;

use litellm_client::admin::generated::{
    JsonRpcBody, JsonRpcEnvelope, JsonRpcId, LicenseEntitlementsReply, PolicyTemplateList,
    PolicyTemplateView,
};
use serde_json::json;

fn envelope() -> JsonRpcEnvelope {
    serde_json::from_value(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"})).unwrap()
}

#[test]
fn a_json_rpc_body_is_one_message_or_a_batch_on_the_wire() {
    let single = JsonRpcBody::from(envelope());
    assert!(matches!(single, JsonRpcBody::JsonRpcEnvelope(_)));
    assert_eq!(
        serde_json::to_value(&single).unwrap(),
        json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"})
    );
    let batch = JsonRpcBody::from(vec![envelope(), envelope()]);
    assert!(matches!(&batch, JsonRpcBody::Array(items) if items.len() == 2));
    assert_eq!(
        serde_json::to_value(&batch)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_json_rpc_id_shows_as_its_bare_value() {
    let numeric = JsonRpcId::from(42_i64);
    assert!(matches!(numeric, JsonRpcId::Int64(42)));
    assert_eq!(numeric.to_string(), "42");
    assert_eq!(JsonRpcId::String("req-1".to_owned()).to_string(), "req-1");
}

#[test]
fn transparent_answers_convert_to_and_from_what_they_wrap() {
    let granted = HashMap::from([("scim".to_owned(), true), ("saml_sso".to_owned(), false)]);
    let reply = LicenseEntitlementsReply::from(granted.clone());
    assert_eq!(reply.get("scim"), Some(&true));
    assert_eq!(reply.len(), 2);
    assert_eq!(HashMap::from(reply), granted);

    let templates: Vec<PolicyTemplateView> = Vec::new();
    let list = PolicyTemplateList::from(templates);
    assert!(list.is_empty());
    assert!(Vec::<PolicyTemplateView>::from(list).is_empty());
}
