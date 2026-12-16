use litellm_cli::output::{OutputFormat, render};
use serde_json::json;

#[test]
fn json_when_not_a_tty_and_table_when_tty() {
    assert_eq!(OutputFormat::resolve(None, true), OutputFormat::Table);
    assert_eq!(OutputFormat::resolve(None, false), OutputFormat::Json);
    assert_eq!(
        OutputFormat::resolve(Some(OutputFormat::Json), true),
        OutputFormat::Json
    );
}

#[test]
fn json_output_is_the_gateway_response_fields_unchanged() {
    let answer = json!({"items": [{"id": "k1", "nested": {"a": [1, 2]}, "unknown": null}], "next_cursor": null});
    let mut out = Vec::new();
    render(OutputFormat::Json, &answer, &mut out).unwrap();
    let back: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(back, answer);
}

#[test]
fn table_shows_scalar_columns_of_a_list() {
    let answer =
        json!([{"id": "k1", "name": "first", "scopes": ["a"]}, {"id": "k2", "name": "second"}]);
    let mut out = Vec::new();
    render(OutputFormat::Table, &answer, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(
        lines[0].starts_with("id") && lines[0].contains("name") && !lines[0].contains("scopes")
    );
    assert!(lines[2].contains("second"));
}

#[test]
fn table_of_one_object_lists_its_fields_and_a_scalar_is_one_line() {
    let answer = json!({"id": "k1", "spend": 1.5, "team": null});
    let mut out = Vec::new();
    render(OutputFormat::Table, &answer, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines, ["id     k1", "spend  1.5", "team   -"]);

    let mut out = Vec::new();
    render(OutputFormat::Table, &json!(true), &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "true\n");
}
