use std::collections::BTreeSet;

use ::xtask::XtaskError;
use ::xtask::openapi_client::{DEFAULT_SPEC, OPS_FILE, render, run};
use litellm_test_suite::{dist_dir, workspace_root};
use serde_json::json;

fn spec(extra_operation: bool) -> serde_json::Value {
    let mut spec = json!({
        "openapi": "3.1.0",
        "paths": {
            "/admin/v1/things": {
                "parameters": [],
                "get": {"operationId": "things_list"},
                "post": {"operationId": "things_create"}
            }
        }
    });
    if extra_operation {
        spec["paths"]["/admin/v1/things"]["delete"] = json!({"operationId": "things_delete"});
    }
    spec
}

fn scratch_root(case: &str, spec: &serde_json::Value) -> std::path::PathBuf {
    let root = dist_dir(case).unwrap();
    let spec_path = root.join(DEFAULT_SPEC);
    std::fs::create_dir_all(spec_path.parent().unwrap()).unwrap();
    std::fs::write(&spec_path, serde_json::to_vec(spec).unwrap()).unwrap();
    root
}

#[test]
fn check_fails_when_generated_files_differ_from_spec() {
    let root = scratch_root("openapi_client_check", &spec(false));
    run(&root, None, false).unwrap();
    run(&root, None, true).unwrap();
    std::fs::write(
        root.join(DEFAULT_SPEC),
        serde_json::to_vec(&spec(true)).unwrap(),
    )
    .unwrap();
    let error = run(&root, None, true).unwrap_err().to_string();
    assert!(error.contains(OPS_FILE), "{error}");
}

#[test]
fn generation_is_deterministic_and_ordered_by_path_then_method() {
    let first = render(&spec(true)).unwrap();
    assert_eq!(first, render(&spec(true)).unwrap());
    let delete = first.find("things_delete").unwrap();
    let get = first.find("things_list").unwrap();
    let post = first.find("things_create").unwrap();
    assert!(delete < get && get < post);
    assert!(!first.contains("parameters"));
}

#[test]
fn an_operation_without_an_id_or_a_repeated_id_is_refused() {
    let mut missing = spec(false);
    missing["paths"]["/admin/v1/things"]["get"] = json!({});
    let err = render(&missing).unwrap_err();
    assert!(
        matches!(
            &err,
            XtaskError::Release(message)
                if message == "openapi-client: get /admin/v1/things has no operationId"
        ),
        "{err:?}"
    );
    let mut repeated = spec(false);
    repeated["paths"]["/admin/v1/things"]["post"] = json!({"operationId": "things_list"});
    let err = render(&repeated).unwrap_err();
    assert!(
        matches!(
            &err,
            XtaskError::Release(message)
                if message == "openapi-client: operationId `things_list` is used twice"
        ),
        "{err:?}"
    );
}

#[test]
fn committed_operation_table_matches_the_console_document() {
    run(&workspace_root(), None, true).unwrap();
}

#[test]
fn every_operation_id_has_a_client_operation() {
    let text = std::fs::read_to_string(workspace_root().join(DEFAULT_SPEC)).unwrap();
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut in_document = BTreeSet::new();
    for item in document["paths"].as_object().unwrap().values() {
        for operation in item.as_object().unwrap().values() {
            if let Some(id) = operation.get("operationId").and_then(|v| v.as_str()) {
                in_document.insert(id.to_owned());
            }
        }
    }
    let in_client: BTreeSet<String> = litellm_client::admin::ops::OPS
        .iter()
        .map(|op| op.id.to_owned())
        .collect();
    assert_eq!(in_client, in_document);
}

fn schema_spec() -> serde_json::Value {
    json!({
        "openapi": "3.1.0",
        "paths": {},
        "components": {"schemas": {
            "Thing": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": {
                    "id": {"type": "string", "format": "uuid", "pattern": "^[a-z]+$"},
                    "when": {"type": ["string", "null"], "format": "date-time"},
                    "count": {"type": "integer", "format": "int64"},
                    "child": {"$ref": "#/components/schemas/Child"}
                }
            },
            "Child": {"type": "object", "properties": {"name": {"type": "string"}}}
        }}
    })
}

// Typify is told to drop what a client must not enforce, so the generated code needs no crate
// beyond serde and serde_json, and a field the gateway adds later does not fail a decode.
#[test]
fn generated_types_need_only_serde_and_ignore_unknown_fields() {
    let text = ::xtask::openapi_client::render_types(&schema_spec()).unwrap();
    assert!(
        text.contains("pub struct Thing") && text.contains("pub struct Child"),
        "{text}"
    );
    for forbidden in ["regress", "chrono", "uuid::", "deny_unknown_fields"] {
        assert!(
            !text.contains(forbidden),
            "generated types mention `{forbidden}`"
        );
    }
    assert_eq!(
        text,
        ::xtask::openapi_client::render_types(&schema_spec()).unwrap()
    );
}

fn secret_spec(extra: Option<(&str, serde_json::Value)>) -> serde_json::Value {
    let mut spec = json!({
        "openapi": "3.1.0",
        "paths": {},
        "components": {"schemas": {
            "SecretBody": {
                "type": "object",
                "required": ["password", "payload", "values"],
                "properties": {
                    "name": {"type": "string"},
                    "password": {"type": "string", "format": "password", "description": "d"},
                    "maybe": {"type": ["string", "null"], "format": "password"},
                    "payload": {"type": "object", "format": "password"},
                    "patch": {"type": ["object", "null"], "format": "password"},
                    "values": {
                        "type": "object",
                        "additionalProperties": {"type": "string", "format": "password"},
                        "propertyNames": {"type": "string"}
                    }
                }
            }
        }}
    });
    if let Some((field, schema)) = extra {
        spec["components"]["schemas"]["SecretBody"]["properties"][field] = schema;
    }
    spec
}

/// The type of `field` in the generated text, without whitespace (rustfmt may wrap a long type).
fn field_type(text: &str, field: &str) -> String {
    // rustfmt ends a wrapped generic argument list with a comma; that comma is not the type.
    let compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .replace(",>", ">");
    let start = compact.find(&format!("pub{field}:")).unwrap() + field.len() + 4;
    let mut depth = 0;
    let (end, _) = compact[start..]
        .char_indices()
        .find(|&(_, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        })
        .unwrap();
    compact[start..start + end].to_owned()
}

// User ruling 155: every `format: password` field is held as the client's redacting `Secret`, a
// nullable one as `Option<Secret>`, a map's values (not its names) as `Secret`, and an unmarked
// field stays a plain `String`.
#[test]
fn password_format_fields_generate_the_redacting_secret_type() {
    let text = ::xtask::openapi_client::render_types(&secret_spec(None)).unwrap();
    assert_eq!(
        field_type(&text, "name"),
        "::std::option::Option<::std::string::String>"
    );
    assert_eq!(field_type(&text, "password"), "crate::Secret");
    assert_eq!(
        field_type(&text, "maybe"),
        "::std::option::Option<crate::Secret>"
    );
    assert_eq!(
        field_type(&text, "payload"),
        "crate::Secret<::serde_json::Map<::std::string::String,::serde_json::Value>>"
    );
    assert_eq!(
        field_type(&text, "patch"),
        "::std::option::Option<crate::Secret<::serde_json::Map<::std::string::String,::serde_json::Value>>>"
    );
    assert_eq!(
        field_type(&text, "values"),
        "::std::collections::HashMap<::std::string::String,crate::Secret>"
    );
}

// A secret mark typify would not convert (another member beside the type, or a JSON type with no
// client Secret type) fails the generation instead of producing a plain field.
#[test]
fn a_password_format_the_client_cannot_map_is_refused() {
    for (field, schema) in [
        (
            "bounded",
            json!({"type": "string", "format": "password", "minLength": 8}),
        ),
        (
            "listed",
            json!({"type": "string", "format": "password", "enum": ["a"]}),
        ),
        ("number", json!({"type": "integer", "format": "password"})),
        (
            "array",
            json!({"type": "array", "format": "password", "items": {"type": "string"}}),
        ),
        ("untyped", json!({"format": "password"})),
        (
            "union",
            json!({"type": ["string", "integer"], "format": "password"}),
        ),
    ] {
        let error = ::xtask::openapi_client::render_types(&secret_spec(Some((field, schema))))
            .unwrap_err()
            .to_string();
        assert!(error.contains("format: password"), "{field}: {error}");
    }
}

#[test]
fn check_covers_the_types_file_too() {
    let root = scratch_root("openapi_client_types_check", &schema_spec());
    run(&root, None, false).unwrap();
    run(&root, None, true).unwrap();
    let types = root.join(::xtask::openapi_client::TYPES_FILE);
    std::fs::write(&types, "// edited by hand\n").unwrap();
    let error = run(&root, None, true).unwrap_err().to_string();
    assert!(
        error.contains(::xtask::openapi_client::TYPES_FILE),
        "{error}"
    );
    assert!(!error.contains(OPS_FILE), "{error}");
}
