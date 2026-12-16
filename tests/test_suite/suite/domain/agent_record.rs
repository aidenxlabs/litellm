//! The agent registry write rules (design §8.23.7, §8.23.7.1): every rule `AgentSpec::validate`
//! applies, in the order it applies them, on specs shaped like the registry's own writes.

use std::collections::BTreeMap;

use litellm_domain::ids::{CredentialId, McpServerId};
use litellm_domain::platform::agent::kill_switch::{KillAuth, KillMethod, KillSwitchConfig};
use litellm_domain::platform::agent::record::{
    AgentDefinition, AgentMcpTool, AgentSpec, CardVersion, ExecutionMode, ModelGroupRef,
    SpecInvalid, is_header_token,
};
use serde_json::json;
use ulid::Ulid;

fn a2a() -> AgentSpec {
    AgentSpec {
        owner_org: None,
        name: "support".to_owned(),
        card: json!({"name": "support", "description": "support agent", "skills": []}),
        card_version: CardVersion::V1_0,
        backend_kind: "a2a".to_owned(),
        backend_url: Some("https://agent.example.com/".to_owned()),
        credential_id: None,
        static_headers: BTreeMap::new(),
        passthrough_headers: Vec::new(),
        kill_switch: None,
        enabled: true,
        execution_mode: ExecutionMode::Autonomous,
        price: None,
        require_trace_id: false,
        guardrails: Vec::new(),
        limit_policy: None,
        bridge_config: None,
        definition: None,
    }
}

fn server(n: u128) -> McpServerId {
    McpServerId::new(Ulid::from_parts(1_793_491_200_000, n))
}

fn tool(n: u128, allowed_tools: Option<Vec<String>>) -> AgentMcpTool {
    AgentMcpTool {
        server_id: server(n),
        allowed_tools,
        auto_execute: false,
    }
}

fn definition() -> AgentDefinition {
    AgentDefinition {
        owner_team: None,
        owner_user: None,
        model_group: ModelGroupRef::Named("support-gpt".to_owned()),
        system_prompt: Some("You answer billing questions.".to_owned()),
        mcp_tools: vec![tool(1, None)],
    }
}

fn model_group(definition: AgentDefinition) -> AgentSpec {
    AgentSpec {
        backend_kind: "model_group".to_owned(),
        backend_url: None,
        definition: Some(definition),
        ..a2a()
    }
}

fn webhook() -> KillSwitchConfig {
    KillSwitchConfig {
        url: "https://hooks.example.com/agents/stop".to_owned(),
        method: KillMethod::Post,
        headers: BTreeMap::new(),
        query_params: BTreeMap::new(),
        body: None,
        auth: None,
        credential_id: None,
        disable_on_fire: false,
    }
}

fn with_kill(kill: KillSwitchConfig) -> AgentSpec {
    AgentSpec {
        kill_switch: Some(kill),
        ..a2a()
    }
}

fn numbered(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|i| format!("{prefix}{i}")).collect()
}

#[test]
fn the_reference_specs_are_valid() {
    assert_eq!(a2a().validate(), Ok(()));
    assert_eq!(model_group(definition()).validate(), Ok(()));
    assert_eq!(with_kill(webhook()).validate(), Ok(()));
}

#[test]
fn the_card_backend_kind_and_backend_address_are_checked_in_order() {
    let cases = [
        (
            AgentSpec {
                card: json!("support agent"),
                ..a2a()
            },
            SpecInvalid::Card,
        ),
        (
            AgentSpec {
                backend_kind: "  ".to_owned(),
                ..a2a()
            },
            SpecInvalid::BackendKind,
        ),
        (
            AgentSpec {
                backend_url: Some("ftp://agent.example.com/".to_owned()),
                ..a2a()
            },
            SpecInvalid::BackendUrl,
        ),
        (
            AgentSpec {
                backend_url: Some("https://user:pw@agent.example.com/".to_owned()),
                ..a2a()
            },
            SpecInvalid::BackendUrl,
        ),
        (
            AgentSpec {
                backend_url: None,
                ..a2a()
            },
            SpecInvalid::BackendUrlMissing,
        ),
    ];
    for (spec, expected) in cases {
        assert_eq!(spec.validate(), Err(expected), "{spec:?}");
    }
}

#[test]
fn headers_are_bounded_in_number_and_need_token_names_and_single_line_values() {
    let too_many = AgentSpec {
        static_headers: numbered("x-static-", 40)
            .into_iter()
            .map(|name| (name, "1".to_owned()))
            .collect(),
        passthrough_headers: numbered("x-pass-", 25),
        ..a2a()
    };
    assert_eq!(too_many.validate(), Err(SpecInvalid::HeaderCount));
    let at_limit = AgentSpec {
        passthrough_headers: numbered("x-pass-", 24),
        ..too_many
    };
    assert_eq!(at_limit.validate(), Ok(()));

    let split_value = AgentSpec {
        static_headers: BTreeMap::from([("x-tenant".to_owned(), "acme\r\nx-admin: 1".to_owned())]),
        ..a2a()
    };
    assert_eq!(split_value.validate(), Err(SpecInvalid::HeaderValue));

    for name in ["x-litellm-team-id", "X-LiteLLM-Key", "x tenant", ""] {
        let spec = AgentSpec {
            passthrough_headers: vec![name.to_owned()],
            ..a2a()
        };
        assert_eq!(spec.validate(), Err(SpecInvalid::HeaderName), "{name:?}");
    }
}

#[test]
fn a_header_token_is_alphanumerics_and_the_rfc_9110_tchar_symbols() {
    for name in ["X-Request-Id", "x_trace", "a!#$%&'*+-.^_`|~z"] {
        assert!(is_header_token(name), "{name}");
    }
    for name in [
        "",
        "x tenant",
        "x:tenant",
        "x/tenant",
        "x\"tenant",
        "x-t\u{e9}nant",
    ] {
        assert!(!is_header_token(name), "{name:?}");
    }
}

#[test]
fn guardrail_names_must_be_printable_and_a_limit_policy_must_be_an_object() {
    let blank_guardrail = AgentSpec {
        guardrails: vec!["pii-mask".to_owned(), " ".to_owned()],
        ..a2a()
    };
    assert_eq!(blank_guardrail.validate(), Err(SpecInvalid::Guardrail));
    let list_policy = AgentSpec {
        limit_policy: Some(json!([{"rpm": 10}])),
        ..a2a()
    };
    assert_eq!(list_policy.validate(), Err(SpecInvalid::LimitPolicy));
    let object_policy = AgentSpec {
        limit_policy: Some(json!({"rpm": 10})),
        ..a2a()
    };
    assert_eq!(object_policy.validate(), Ok(()));
}

#[test]
fn a_kill_switch_is_bounded_and_its_auth_shape_and_credential_come_together() {
    let credential = Some(CredentialId::new(Ulid::from_parts(1_793_491_200_000, 9)));
    let too_many = KillSwitchConfig {
        headers: numbered("x-hook-", 40)
            .into_iter()
            .map(|name| (name, "1".to_owned()))
            .collect(),
        query_params: numbered("q", 25)
            .into_iter()
            .map(|name| (name, "1".to_owned()))
            .collect(),
        ..webhook()
    };
    let refused = [
        too_many,
        KillSwitchConfig {
            query_params: BTreeMap::from([(String::new(), "1".to_owned())]),
            ..webhook()
        },
        KillSwitchConfig {
            query_params: BTreeMap::from([("agent".to_owned(), "a\u{1}b".to_owned())]),
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::Bearer),
            ..webhook()
        },
        KillSwitchConfig {
            credential_id: credential,
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::ApiKey {
                header_name: "x kill key".to_owned(),
            }),
            credential_id: credential,
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::Basic {
                username: "ops:admin".to_owned(),
            }),
            credential_id: credential,
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::Basic {
                username: String::new(),
            }),
            credential_id: credential,
            ..webhook()
        },
    ];
    for kill in refused {
        assert_eq!(
            with_kill(kill.clone()).validate(),
            Err(SpecInvalid::KillSwitch),
            "{kill:?}"
        );
    }
    let accepted = [
        KillSwitchConfig {
            auth: Some(KillAuth::Bearer),
            credential_id: credential,
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::ApiKey {
                header_name: "X-Kill-Key".to_owned(),
            }),
            credential_id: credential,
            ..webhook()
        },
        KillSwitchConfig {
            auth: Some(KillAuth::Basic {
                username: "ops".to_owned(),
            }),
            credential_id: credential,
            query_params: BTreeMap::from([("agent".to_owned(), "support".to_owned())]),
            ..webhook()
        },
    ];
    for kill in accepted {
        assert_eq!(with_kill(kill.clone()).validate(), Ok(()), "{kill:?}");
    }
}

#[test]
fn a_definition_names_a_printable_group_and_bounds_its_tools() {
    let refused = [
        AgentDefinition {
            model_group: ModelGroupRef::Named("g".repeat(257)),
            ..definition()
        },
        AgentDefinition {
            model_group: ModelGroupRef::Named(" ".to_owned()),
            ..definition()
        },
        AgentDefinition {
            mcp_tools: (1..=33).map(|n| tool(n, None)).collect(),
            ..definition()
        },
        AgentDefinition {
            mcp_tools: vec![tool(1, Some(Vec::new()))],
            ..definition()
        },
        AgentDefinition {
            mcp_tools: vec![tool(1, Some(numbered("tool_", 257)))],
            ..definition()
        },
        AgentDefinition {
            mcp_tools: vec![tool(1, Some(vec!["search\u{7}".to_owned()]))],
            ..definition()
        },
    ];
    for definition in refused {
        assert_eq!(
            model_group(definition.clone()).validate(),
            Err(SpecInvalid::Definition),
            "{definition:?}"
        );
    }
    let at_limits = AgentDefinition {
        model_group: ModelGroupRef::Named("g".repeat(256)),
        mcp_tools: (1..=32)
            .map(|n| tool(n, Some(numbered("tool_", 256))))
            .collect(),
        ..definition()
    };
    assert_eq!(model_group(at_limits).validate(), Ok(()));
}

#[test]
fn a_definition_debug_line_leaves_out_the_system_prompt() {
    let shown = format!("{:?}", definition());
    assert!(shown.starts_with("AgentDefinition {"), "{shown}");
    assert!(shown.contains("has_system_prompt: true"), "{shown}");
    assert!(shown.contains("Named(\"support-gpt\")"), "{shown}");
    assert!(!shown.contains("billing questions"), "{shown}");
}
