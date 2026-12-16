use litellm_domain::mcp::openapi::{
    ArgumentError, HttpMethod, OpenApiSpec, Param, ParamPlace, SpecError, SpecLimits,
};
use serde_json::{Map, Value, json};
use url::Url;

fn parse(document: &str) -> Result<OpenApiSpec, SpecError> {
    OpenApiSpec::parse(document.as_bytes(), SpecLimits::default())
}

const SEARCH: &str = r#"
openapi: 3.0.3
paths:
  /search:
    post:
      operationId: search
      parameters:
        - {name: tag, in: query, schema: {type: array, items: {type: string}}}
        - {name: page, in: query, schema: {type: integer}}
        - {name: X-Dry-Run, in: header, schema: {type: boolean}}
      requestBody:
        content:
          application/json:
            schema: {type: object}
"#;

/// Ten operations that each reference one shared parameter: the document holds 143 nodes
/// (values plus map keys), while inlining the reference once per operation costs 19 nodes each,
/// 190 in all.
fn region_status_document() -> Vec<u8> {
    let regions = [
        "us-east-1",
        "us-east-2",
        "us-west-1",
        "us-west-2",
        "eu-west-1",
        "eu-west-2",
        "eu-central-1",
        "ap-south-1",
        "ap-northeast-1",
        "ap-southeast-1",
        "ap-southeast-2",
        "sa-east-1",
    ];
    let paths: Map<String, Value> = (0..10)
        .map(|i| {
            (
                format!("/regions/{i}/status"),
                json!({"get": {
                    "operationId": format!("region_status_{i}"),
                    "parameters": [{"$ref": "#/components/parameters/Region"}]
                }}),
            )
        })
        .collect();
    serde_json::to_vec(&json!({
        "openapi": "3.0.3",
        "paths": paths,
        "components": {"parameters": {"Region": {
            "name": "region",
            "in": "query",
            "schema": {"type": "string", "enum": regions}
        }}}
    }))
    .unwrap()
}

#[test]
fn malformed_documents_are_refused_with_a_named_reason() {
    let cases = [
        (
            "swagger: '2.0'\npaths: {}\n",
            SpecError::Version,
            "openapi_version",
        ),
        ("", SpecError::Version, "openapi_version"),
        (
            "openapi: 3.0.3\ninfo: {title: No paths}\n",
            SpecError::NoPaths,
            "paths",
        ),
        (
            "openapi: 3.0.3\npaths:\n  pets:\n    get: {operationId: listPets}\n",
            SpecError::BadPath,
            "bad_path",
        ),
        (
            "openapi: 3.0.3\npaths:\n  /pets?limit=1:\n    get: {operationId: listPets}\n",
            SpecError::BadPath,
            "bad_path",
        ),
        (
            "openapi: 3.0.3\npaths:\n  /pets:\n    get: {operationId: listPets}\n  /animals:\n    get: {operationId: ListPets}\n",
            SpecError::DuplicateOperation,
            "duplicate_operation",
        ),
        (
            "openapi: 3.0.3\npaths:\n  /pets:\n    summary: Pets without operations\n",
            SpecError::NoOperations,
            "no_operations",
        ),
        ("openapi: [3.0.3\n", SpecError::Syntax, "parse"),
        (
            "openapi: !custom 3.0.3\npaths: {}\n",
            SpecError::Syntax,
            "parse",
        ),
    ];
    for (document, error, reason) in cases {
        assert_eq!(parse(document).unwrap_err(), error, "{document:?}");
        assert_eq!(error.reason(), reason);
    }
    for (error, reason) in [
        (SpecError::TooLarge, "too_large"),
        (SpecError::TooManyNodes, "too_many_nodes"),
        (SpecError::RefDepth, "ref_depth"),
    ] {
        assert_eq!(error.reason(), reason);
    }
}

#[test]
fn a_json_document_keeps_its_integers_booleans_and_nulls() {
    let document = json!({
        "openapi": "3.1.0",
        "servers": [{
            "url": "https://{region}.api.example.com/v{version}",
            "variables": {"region": {"default": "eu"}, "version": {"default": "2"}}
        }],
        "paths": {"/items": {"get": {
            "operationId": "listItems",
            "description": "List items",
            "parameters": [
                {
                    "name": "limit",
                    "in": "query",
                    "required": false,
                    "schema": {"type": "integer", "minimum": 1, "maximum": 100, "default": null}
                },
                {"name": "offset", "in": "query", "schema": {"type": "integer", "minimum": -100}}
            ]
        }}}
    });
    let spec = OpenApiSpec::parse(
        &serde_json::to_vec(&document).unwrap(),
        SpecLimits::default(),
    )
    .unwrap();
    assert_eq!(spec.server_url(), Some("https://eu.api.example.com/v2"));
    let tools = spec.tools();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "listitems");
    assert_eq!(tools[0].description.as_deref(), Some("List items"));
    assert_eq!(
        tools[0].input_schema,
        json!({
            "type": "object",
            "properties": {
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": null},
                "offset": {"type": "integer", "minimum": -100}
            },
            "required": []
        })
    );
}

#[test]
fn a_yaml_document_keeps_its_integers_booleans_and_nulls() {
    let document = r#"
openapi: 3.0.3
paths:
  /items:
    get:
      operationId: listItems
      description: List items
      parameters:
        - name: limit
          in: query
          required: false
          schema: {type: integer, minimum: 1, maximum: 100, default: null}
        - name: offset
          in: query
          schema: {type: integer, minimum: -100}
"#;
    let tools = parse(document).unwrap().tools();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "listitems");
    assert_eq!(
        tools[0].input_schema,
        json!({
            "type": "object",
            "properties": {
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": null},
                "offset": {"type": "integer", "minimum": -100}
            },
            "required": []
        })
    );
}

#[test]
fn a_json_document_keeps_a_decimal_bound_as_a_number() {
    let document = br#"{"openapi":"3.0.3","paths":{"/quotes":{"get":{"operationId":"getQuote","parameters":[{"name":"ratio","in":"query","schema":{"type":"number","minimum":0.5}}]}}}}"#;
    let spec = OpenApiSpec::parse(document, SpecLimits::default()).unwrap();
    assert_eq!(
        spec.tools()[0].input_schema["properties"]["ratio"]["minimum"],
        json!(0.5)
    );
}

#[test]
fn a_yaml_document_keeps_a_decimal_bound_and_refuses_an_infinite_one() {
    let finite = "openapi: 3.0.3\npaths:\n  /quotes:\n    get:\n      operationId: getQuote\n      parameters:\n        - name: ratio\n          in: query\n          schema: {type: number, minimum: 0.5}\n";
    assert_eq!(
        parse(finite).unwrap().tools()[0].input_schema["properties"]["ratio"]["minimum"],
        json!(0.5)
    );
    assert_eq!(
        parse(&finite.replace("0.5", ".inf")).unwrap_err(),
        SpecError::Syntax
    );
}

#[test]
fn the_node_budget_bounds_both_the_read_and_the_ref_inlining() {
    let document = region_status_document();
    let limits = |max_nodes| SpecLimits {
        max_nodes,
        ..SpecLimits::default()
    };
    let spec = OpenApiSpec::parse(&document, SpecLimits::default()).unwrap();
    assert_eq!(spec.tools().len(), 10);
    let region =
        &spec.operation("region_status_0").unwrap().tool.input_schema["properties"]["region"];
    assert_eq!(region["enum"].as_array().unwrap().len(), 12);
    assert_eq!(
        OpenApiSpec::parse(&document, limits(142)).unwrap_err(),
        SpecError::TooManyNodes,
        "the read stops one node short of the document"
    );
    assert_eq!(
        OpenApiSpec::parse(&document, limits(160)).unwrap_err(),
        SpecError::TooManyNodes,
        "the document fits, the inlined references do not"
    );
}

#[test]
fn parameters_without_a_name_or_in_an_unsupported_place_are_skipped() {
    let document = r##"
openapi: 3.0.3
paths:
  /reports/{reportId}:
    get:
      operationId: getReport
      parameters:
        - name: reportId
          in: path
          schema: {type: string}
        - name: format
          in: query
          schema:
            type: string
            enum: [pdf, csv]
        - name: session
          in: cookie
          schema: {type: string}
        - in: query
          schema: {type: string}
        - name: X-Tenant
          in: header
          schema:
            $ref: "./common.yaml#/components/schemas/Tenant"
        - name: X-Trace
          in: header
          schema:
            $ref: "#/components/schemas/Missing"
"##;
    let spec = parse(document).unwrap();
    let operation = spec.operation("getreport").unwrap();
    assert_eq!(operation.method, HttpMethod::Get);
    assert_eq!(operation.path, "/reports/{reportId}");
    assert!(!operation.has_body);
    let param = |name: &str, place, required| Param {
        name: name.to_owned(),
        place,
        required,
    };
    assert_eq!(
        operation.params,
        vec![
            param("reportId", ParamPlace::Path, true),
            param("format", ParamPlace::Query, false),
            param("X-Tenant", ParamPlace::Header, false),
            param("X-Trace", ParamPlace::Header, false),
        ]
    );
    assert_eq!(
        operation.tool.input_schema,
        json!({
            "type": "object",
            "properties": {
                "reportId": {"type": "string"},
                "format": {"type": "string", "enum": ["pdf", "csv"]},
                "X-Tenant": {},
                "X-Trace": {}
            },
            "required": ["reportId"]
        }),
        "an external and a dangling reference both end in an empty schema"
    );
}

#[test]
fn a_server_variable_without_a_default_leaves_no_server_address() {
    let document = "openapi: 3.0.3\nservers:\n  - url: \"https://{tenant}.example.com\"\n    variables:\n      tenant:\n        enum: [acme, globex]\npaths:\n  /ping:\n    get: {operationId: ping}\n";
    assert_eq!(parse(document).unwrap().server_url(), None);
}

#[test]
fn a_call_without_arguments_prepares_the_bare_operation() {
    let spec = parse(SEARCH).unwrap();
    let operation = spec.operation("search").unwrap();
    let base = Url::parse("https://api.example.com/v1/").unwrap();
    let null = Value::Null;
    for arguments in [None, Some(&null)] {
        let prepared = spec.prepare(operation, &base, arguments).unwrap();
        assert_eq!(prepared.method, HttpMethod::Post);
        assert_eq!(prepared.url.as_str(), "https://api.example.com/v1/search");
        assert!(prepared.headers.is_empty());
        assert_eq!(prepared.body, None);
    }
    assert_eq!(
        spec.prepare(operation, &base, Some(&json!(["shoes"]))),
        Err(ArgumentError::NotAnObject)
    );
}

#[test]
fn query_arrays_header_scalars_and_a_json_text_body_reach_the_request() {
    let spec = parse(SEARCH).unwrap();
    let operation = spec.operation("search").unwrap();
    let base = Url::parse("https://api.example.com/v1/").unwrap();
    let arguments = json!({
        "tag": ["red", 7, {"size": "m"}, null],
        "X-Dry-Run": true,
        "body": "{\"q\":\"shoes\"}"
    });
    let prepared = spec.prepare(operation, &base, Some(&arguments)).unwrap();
    assert_eq!(prepared.url.path(), "/v1/search");
    let pairs: Vec<(String, String)> = prepared
        .url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("tag".to_owned(), "red".to_owned()),
            ("tag".to_owned(), "7".to_owned()),
            ("tag".to_owned(), r#"{"size":"m"}"#.to_owned()),
        ],
        "a null item is dropped and an absent parameter adds nothing"
    );
    assert_eq!(
        prepared.headers,
        vec![("X-Dry-Run".to_owned(), "true".to_owned())]
    );
    assert_eq!(prepared.body, Some(json!({"q": "shoes"})));
}

#[test]
fn a_body_that_is_not_json_text_is_sent_as_given() {
    let spec = parse(SEARCH).unwrap();
    let operation = spec.operation("search").unwrap();
    let base = Url::parse("https://api.example.com/v1/").unwrap();
    for body in [json!("plain words"), json!({"q": "shoes", "limit": 5})] {
        let prepared = spec
            .prepare(operation, &base, Some(&json!({"body": body.clone()})))
            .unwrap();
        assert_eq!(prepared.body, Some(body));
    }
}

#[test]
fn a_base_address_without_a_tuple_origin_is_refused() {
    let spec = parse(SEARCH).unwrap();
    let operation = spec.operation("search").unwrap();
    let base = Url::parse("file:///srv/api").unwrap();
    assert_eq!(
        spec.prepare(operation, &base, None),
        Err(ArgumentError::BadUrl)
    );
}
