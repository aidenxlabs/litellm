//! Typed settings namespaces and branding image checks (plan P10 Task 33; design §8.11.9).

use litellm_domain::admin::settings::{
    AssetRefusal, HubSettings, ImageKind, MAX_ASSET_BYTES, ObservabilitySettings,
    ReleaseCheckSettings, UiSettings, check_asset,
};
use serde_json::json;

#[test]
fn each_namespace_rejects_unknown_fields_and_validates_bounds() {
    assert!(
        serde_json::from_value::<ObservabilitySettings>(
            json!({"trace_url_template": null, "extra": 1})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<ReleaseCheckSettings>(
            json!({"enabled": false, "url": "https://releases.example.test/latest"})
        )
        .is_err()
    );
    assert!(serde_json::from_value::<UiSettings>(json!({"theme": null, "nav_visibility": [], "page_access": [], "banner": null, "default_language": "en", "q": 1})).is_err());
    assert!(
        serde_json::from_value::<HubSettings>(
            json!({"public_catalog": false, "introduction": null, "useful_links": [], "q": 1})
        )
        .is_err()
    );

    let obs = |t: Option<&str>| ObservabilitySettings {
        trace_url_template: t.map(str::to_owned),
    };
    assert!(obs(None).validate().is_ok());
    assert!(
        obs(Some("https://trace.example.test/t/{trace_id}"))
            .validate()
            .is_ok()
    );
    for bad in [
        "http://trace.example.test/{trace_id}",
        "https://trace.example.test/t",
        "javascript:{trace_id}",
        "https://",
    ] {
        assert!(obs(Some(bad)).validate().is_err(), "{bad}");
    }
    assert_eq!(
        serde_json::from_value::<ReleaseCheckSettings>(json!({"enabled": true})).unwrap(),
        ReleaseCheckSettings { enabled: true }
    );
    let ui = |lang: &str, banner: Option<String>| UiSettings {
        theme: None,
        nav_visibility: Vec::new(),
        page_access: Vec::new(),
        banner,
        default_language: lang.to_owned(),
    };
    assert!(ui("auto", None).validate().is_ok());
    assert!(ui("en", None).validate().is_ok());
    assert!(ui("zh-CN", None).validate().is_ok());
    assert!(ui("zh", None).validate().is_err());
    assert!(ui("xx", None).validate().is_err());
    assert!(ui("en", Some("b".repeat(501))).validate().is_err());
    for (theme, allowed) in [
        ("light", true),
        ("dark", true),
        ("ocean", false),
        ("Dark", false),
        ("", false),
    ] {
        let settings = UiSettings {
            theme: Some(theme.to_owned()),
            ..ui("en", None)
        };
        assert_eq!(settings.validate().is_ok(), allowed, "theme {theme:?}");
    }
    let hub = |links: Vec<&str>| HubSettings {
        public_catalog: true,
        introduction: None,
        useful_links: links.into_iter().map(str::to_owned).collect(),
    };
    assert!(hub(vec!["https://docs.example.test"]).validate().is_ok());
    assert!(hub(vec!["http://docs.example.test"]).validate().is_err());
}

#[test]
fn branding_images_are_bitmaps_by_magic_number_within_512_kib() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    assert_eq!(check_asset(&png), Ok(ImageKind::Png));
    assert_eq!(check_asset(&[0xFF, 0xD8, 0xFF, 0xE0]), Ok(ImageKind::Jpeg));
    assert_eq!(check_asset(b"RIFF\0\0\0\0WEBPVP8 "), Ok(ImageKind::Webp));
    assert_eq!(check_asset(&[0, 0, 1, 0, 1, 0]), Ok(ImageKind::Ico));
    assert_eq!(ImageKind::Png.content_type(), "image/png");
    // SVG, HTML and a PNG name on other bytes are not bitmaps.
    for bytes in [
        &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
        b"<html>",
        b"",
        b"GIF89a",
    ] {
        assert_eq!(check_asset(bytes), Err(AssetRefusal::UnsupportedType));
    }
    let mut big = png.to_vec();
    big.resize(MAX_ASSET_BYTES + 1, 0);
    assert_eq!(check_asset(&big), Err(AssetRefusal::TooLarge));
    big.truncate(MAX_ASSET_BYTES);
    assert_eq!(check_asset(&big), Ok(ImageKind::Png));
}

#[test]
fn routing_request_logging_and_websearch_shapes_refuse_unknown_keys_and_bad_bounds() {
    use litellm_domain::admin::settings::{
        BodyMode, RequestLoggingSettings, RoutingDefaults, WebsearchInterceptionSettings,
    };
    // Routing defaults: every field optional, nothing unknown.
    assert!(serde_json::from_value::<RoutingDefaults>(json!({})).is_ok());
    assert!(
        serde_json::from_value::<RoutingDefaults>(json!({"cooldown": {"cooldown_ms": 5000}}))
            .is_ok()
    );
    assert!(serde_json::from_value::<RoutingDefaults>(json!({"nonsense": 1})).is_err());
    assert!(
        serde_json::from_value::<RoutingDefaults>(
            json!({"cooldown": {"cooldown_ms": 5000, "x": 1}})
        )
        .is_err()
    );
    // Request logging: privacy-first defaults and the bounds of §8.26.4.
    let defaults = RequestLoggingSettings::default();
    assert_eq!(defaults.body_mode, BodyMode::None);
    assert_eq!(
        (defaults.body_retention_days, defaults.max_body_bytes),
        (7, 65_536)
    );
    assert!(defaults.validate(30, &Default::default()).is_ok());
    assert!(
        serde_json::from_value::<RequestLoggingSettings>(json!({"body_mode": "everything"}))
            .is_err()
    );
    assert!(serde_json::from_value::<RequestLoggingSettings>(json!({"surprise": true})).is_err());
    let with = |f: fn(&mut RequestLoggingSettings)| {
        let mut s = RequestLoggingSettings::default();
        f(&mut s);
        s.validate(30, &Default::default())
    };
    assert!(with(|s| s.body_retention_days = 0).is_err());
    assert!(with(|s| s.body_retention_days = 31).is_err());
    assert!(with(|s| s.max_body_bytes = 0).is_err());
    assert!(with(|s| s.success_sample_rate = 1.5).is_err());
    assert!(with(|s| s.success_sample_rate = f64::NAN).is_err());
    assert!(with(|s| s.redaction.extra_patterns = vec![String::new()]).is_err());
    assert!(with(|s| s.redaction.extra_patterns = vec!["a".repeat(501)]).is_err());
    assert!(with(|s| s.body_mode = BodyMode::All).is_ok());
    // Web search interception.
    assert!(
        serde_json::from_value::<WebsearchInterceptionSettings>(json!({"enabled": false, "x": 1}))
            .is_err()
    );
    let on = WebsearchInterceptionSettings {
        enabled: true,
        ..Default::default()
    };
    assert!(on.validate().is_err(), "enabled needs a search tool");
    let ok = WebsearchInterceptionSettings {
        enabled: true,
        enabled_providers: Some(vec!["openai".into()]),
        search_tool_name: Some("web".into()),
        max_agentic_loops: None,
    };
    assert!(ok.validate().is_ok());
}

#[test]
fn team_defaults_stay_inside_the_organization_and_user_defaults_are_never_administrators() {
    use litellm_domain::admin::settings::{
        OrgBounds, TenantDefaultsTeam, TenantDefaultsUser, check_within_org,
    };
    use litellm_domain::authz::Role;
    use litellm_domain::limits::{Budget, BudgetPeriod, LimitPolicy};
    use litellm_domain::money::Money;
    use rust_decimal::Decimal;

    let hard = |limit: &str| LimitPolicy {
        budget: Some(Budget {
            hard_limit: Some(Money::new(Decimal::from_str_exact(limit).unwrap())),
            soft_limit: None,
            period: BudgetPeriod::Month,
        }),
        ..LimitPolicy::default()
    };
    let bounds = OrgBounds {
        limit_policy: Some(hard("100")),
        allowed_models: vec!["m1".to_owned()],
    };
    let models = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert!(check_within_org(Some(&hard("100")), &models(&["m1"]), &bounds).is_ok());
    assert!(
        check_within_org(None, &[], &bounds).is_ok(),
        "nothing stated inherits"
    );
    assert_eq!(
        check_within_org(Some(&hard("101")), &[], &bounds)
            .unwrap_err()
            .path,
        "limit_policy"
    );
    assert_eq!(
        check_within_org(None, &models(&["m1", "m2"]), &bounds)
            .unwrap_err()
            .path,
        "allowed_models"
    );
    // An organization without ceilings bounds nothing.
    assert!(check_within_org(Some(&hard("1000")), &models(&["x"]), &OrgBounds::default()).is_ok());

    assert!(
        serde_json::from_value::<TenantDefaultsTeam>(json!({"allowed_models": [], "x": 1}))
            .is_err()
    );
    assert!(
        TenantDefaultsTeam {
            limit_policy: None,
            allowed_models: vec![String::new()],
        }
        .validate()
        .is_err()
    );
    let role = |name: &str| {
        TenantDefaultsUser {
            platform_role: Some(name.to_owned()),
        }
        .role()
    };
    assert_eq!(role("platform_viewer"), Ok(Some(Role::PlatformViewer)));
    for refused in [
        "platform_admin",
        "billing_admin",
        "org_admin",
        "member",
        "root",
        "",
    ] {
        assert!(role(refused).is_err(), "{refused}");
    }
    assert_eq!(TenantDefaultsUser::default().role(), Ok(None));
}

#[test]
fn a_team_default_with_an_invalid_limit_policy_is_refused() {
    use litellm_domain::admin::settings::{SettingsError, TenantDefaultsTeam};
    use litellm_domain::limits::{Budget, BudgetPeriod, LimitPolicy};
    use litellm_domain::money::Money;
    use rust_decimal::Decimal;

    let soft_above_hard = LimitPolicy {
        budget: Some(Budget {
            hard_limit: Some(Money::new(Decimal::new(10, 0))),
            soft_limit: Some(Money::new(Decimal::new(20, 0))),
            period: BudgetPeriod::Month,
        }),
        ..LimitPolicy::default()
    };
    assert_eq!(
        TenantDefaultsTeam {
            limit_policy: Some(soft_above_hard),
            allowed_models: vec!["gpt-4o".to_owned()],
        }
        .validate(),
        Err(SettingsError {
            path: "limit_policy",
            reason: "is not a valid limit policy",
        })
    );
}

#[test]
fn routing_defaults_are_the_policy_of_a_group_that_sets_nothing_else() {
    use litellm_domain::admin::settings::RoutingDefaults;
    use litellm_domain::router::policy::RoutingPolicy;
    use litellm_domain::router::strategy::Strategy;

    let defaults: RoutingDefaults = serde_json::from_value(
        json!({"strategy": "least_busy", "cooldown": {"cooldown_ms": 5000}}),
    )
    .unwrap();
    assert_eq!(defaults.validate(), Ok(()));
    assert_eq!(
        defaults.fill(RoutingPolicy::default()),
        RoutingPolicy {
            strategy: Strategy::LeastBusy,
            cooldown: defaults.cooldown.clone(),
            ..RoutingPolicy::default()
        }
    );
    assert_eq!(
        RoutingDefaults::default().fill(RoutingPolicy::default()),
        RoutingPolicy::default()
    );
}

/// A section the group changed stays as the group wrote it, whole; the others are the defaults',
/// each fallback chain on its own. What the defaults have no section for is the group's.
#[test]
fn a_group_keeps_each_section_it_sets_and_takes_the_rest_from_the_defaults() {
    use litellm_domain::admin::settings::RoutingDefaults;
    use litellm_domain::router::policy::RoutingPolicy;
    use litellm_domain::router::retry::RetryPolicy;

    let (a, b, c) = (group_id(1), group_id(2), group_id(3));
    let defaults: RoutingDefaults = serde_json::from_value(json!({
        "strategy": "least_busy",
        "retry": {"per_class": {"server": 5}, "base_ms": 100, "max_ms": 900},
        "fallbacks": {"generic": [a], "context_window": [b]},
        "cooldown": {"cooldown_ms": 5000},
        "timeouts": {"max_retries": 7},
    }))
    .unwrap();
    let own: RoutingPolicy = serde_json::from_value(json!({
        "retry": {"base_ms": 50},
        "fallbacks": {"generic": [c]},
        "mid_stream_continuation": true,
    }))
    .unwrap();
    let filled = defaults.fill(own);
    assert_eq!(
        filled.retry,
        RetryPolicy {
            base_ms: 50,
            ..RetryPolicy::default()
        },
        "the retries of the group are taken whole"
    );
    assert_eq!(filled.fallbacks.generic, [c]);
    assert_eq!(filled.fallbacks.context_window, [b]);
    assert!(filled.fallbacks.content_policy.is_empty() && filled.fallbacks.budget.is_empty());
    assert_eq!(filled.strategy, defaults.strategy);
    assert_eq!(filled.cooldown, defaults.cooldown);
    assert_eq!(filled.timeouts, defaults.timeouts);
    assert!(filled.mid_stream_continuation);

    let set: RoutingPolicy = serde_json::from_value(json!({
        "strategy": "usage_based",
        "cooldown": {"cooldown_ms": 1},
        "timeouts": {"max_retries": 1},
    }))
    .unwrap();
    let kept = defaults.fill(set.clone());
    assert_eq!(
        (kept.strategy, kept.cooldown, kept.timeouts),
        (set.strategy, set.cooldown, set.timeouts)
    );
    assert_eq!(kept.retry, defaults.retry);
}

/// The global fallbacks are for global groups: the prompts of an organization's private group do
/// not reach a model of the platform by them. No group falls back to itself.
#[test]
fn the_global_fallbacks_go_for_global_groups_and_never_to_the_group_itself() {
    use litellm_domain::admin::fallback_graph::GroupOwner;
    use litellm_domain::admin::settings::RoutingDefaults;
    use litellm_domain::ids::OrgId;
    use litellm_domain::router::fallback::FallbackPolicy;

    let (a, b) = (group_id(1), group_id(2));
    let defaults: RoutingDefaults = serde_json::from_value(json!({
        "strategy": "least_busy",
        "fallbacks": {"generic": [a, b], "context_window": [b, a], "content_policy": [b],
            "budget": [a]},
    }))
    .unwrap();
    assert_eq!(
        defaults.for_group(group_id(3), GroupOwner::Global),
        defaults
    );
    assert_eq!(
        defaults.for_group(b, GroupOwner::Global),
        RoutingDefaults {
            fallbacks: FallbackPolicy {
                generic: vec![a],
                context_window: vec![a],
                content_policy: Vec::new(),
                budget: vec![a],
            },
            ..defaults.clone()
        }
    );
    let org = GroupOwner::Org(OrgId::new(ulid::Ulid::from(9u128)));
    assert_eq!(
        defaults.for_group(group_id(3), org),
        RoutingDefaults {
            fallbacks: FallbackPolicy::default(),
            ..defaults.clone()
        }
    );
}

/// The defaults are in force for every group that sets nothing, so what makes no valid policy is
/// refused when it is saved, at its section.
#[test]
fn routing_defaults_that_make_no_valid_policy_are_refused() {
    use litellm_domain::admin::settings::RoutingDefaults;

    for (value, path) in [
        (json!({"retry": {"base_ms": 900, "max_ms": 100}}), "retry"),
        (json!({"retry": {"base_ms": 9000}}), "retry"),
        (
            json!({"timeouts": {"timeouts": {"idle_ms": 0}}}),
            "timeouts",
        ),
    ] {
        let defaults: RoutingDefaults = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            defaults.validate().unwrap_err().path,
            path,
            "{value} is refused at {path}"
        );
    }
    let usable: RoutingDefaults =
        serde_json::from_value(json!({"retry": {"base_ms": 100, "max_ms": 100}})).unwrap();
    assert_eq!(usable.validate(), Ok(()));
}

fn group_id(n: u128) -> litellm_domain::ids::ModelGroupId {
    litellm_domain::ids::ModelGroupId::new(ulid::Ulid::from(n))
}

/// Each of the two lists of the console settings is refused at its own path.
#[test]
fn each_navigation_list_that_is_too_long_is_named() {
    let of = |nav: usize, pages: usize| UiSettings {
        theme: None,
        nav_visibility: vec!["spend".to_owned(); nav],
        page_access: vec!["spend".to_owned(); pages],
        banner: None,
        default_language: "auto".to_owned(),
    };
    assert_eq!(of(100, 100).validate(), Ok(()));
    assert_eq!(of(101, 0).validate().unwrap_err().path, "nav_visibility");
    assert_eq!(of(0, 101).validate().unwrap_err().path, "page_access");
}

#[test]
fn a_search_tool_name_is_1_to_128_bytes_even_when_interception_is_off() {
    use litellm_domain::admin::settings::{SettingsError, WebsearchInterceptionSettings};
    let named = |name: String, enabled: bool| WebsearchInterceptionSettings {
        enabled,
        enabled_providers: Some(vec!["openai".to_owned()]),
        search_tool_name: Some(name),
        max_agentic_loops: None,
    };
    let refused = Err(SettingsError {
        path: "search_tool_name",
        reason: "must be 1 to 128 bytes",
    });
    assert_eq!(named(String::new(), true).validate(), refused);
    assert_eq!(named(String::new(), false).validate(), refused);
    assert_eq!(named("w".repeat(129), true).validate(), refused);
    assert_eq!(named("w".repeat(128), true).validate(), Ok(()));
}

#[test]
fn a_marketplace_override_may_require_auth_but_never_drop_the_platform_requirement() {
    use litellm_domain::admin::settings::ClaudeCodeMarketplaceSettings;
    let on = ClaudeCodeMarketplaceSettings {
        auth_required: true,
    };
    let off = ClaudeCodeMarketplaceSettings {
        auth_required: false,
    };
    assert!(off.loosens(&on));
    assert!(!on.loosens(&on));
    assert!(!on.loosens(&off));
    assert!(!off.loosens(&off));
    assert_eq!(ClaudeCodeMarketplaceSettings::effective(on, Some(off)), on);
    assert_eq!(ClaudeCodeMarketplaceSettings::effective(off, Some(on)), on);
    assert_eq!(ClaudeCodeMarketplaceSettings::effective(off, None), off);
}

/// User ruling 262: the legacy `websearch_interception_params` are the namespace's fields. An absent
/// provider list is the reference's default (`bedrock`), an empty one enables no provider, a call
/// is intercepted only when every candidate provider is enabled, and the loop ceiling is 1 to 10
/// (3 when absent).
#[test]
fn websearch_settings_apply_only_when_every_candidate_provider_is_enabled() {
    use litellm_domain::admin::settings::WebsearchInterceptionSettings;
    let names = |list: &[&str]| list.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    let parsed: WebsearchInterceptionSettings = serde_json::from_value(
        json!({"enabled": true, "search_tool_name": "tavily", "max_agentic_loops": 5}),
    )
    .unwrap();
    assert!(parsed.validate().is_ok());
    assert_eq!(parsed.max_loops(), 5);
    assert!(parsed.applies_to(&names(&["bedrock"])));
    assert!(!parsed.applies_to(&names(&["openai"])));
    assert!(
        !parsed.applies_to(&[]),
        "a call with no known candidate is never intercepted"
    );
    let listed = WebsearchInterceptionSettings {
        enabled_providers: Some(names(&["bedrock", "vertex_ai"])),
        max_agentic_loops: None,
        ..parsed.clone()
    };
    assert_eq!(listed.max_loops(), 3);
    assert!(listed.applies_to(&names(&["bedrock", "vertex_ai"])));
    assert!(
        !listed.applies_to(&names(&["bedrock", "openai"])),
        "a candidate that is not enabled keeps the native tool"
    );
    let none = WebsearchInterceptionSettings {
        enabled_providers: Some(Vec::new()),
        ..parsed.clone()
    };
    assert!(!none.applies_to(&names(&["bedrock"])));
    let off = WebsearchInterceptionSettings {
        enabled: false,
        ..parsed.clone()
    };
    assert!(!off.applies_to(&names(&["bedrock"])));
    for loops in [0, 11] {
        let bad = WebsearchInterceptionSettings {
            max_agentic_loops: Some(loops),
            ..parsed.clone()
        };
        assert!(bad.validate().is_err(), "{loops}");
    }
    let ten = WebsearchInterceptionSettings {
        max_agentic_loops: Some(10),
        ..parsed
    };
    assert!(ten.validate().is_ok());
    assert!(
        serde_json::from_value::<WebsearchInterceptionSettings>(json!({"max_agentic_loops": -1}))
            .is_err()
    );
}
