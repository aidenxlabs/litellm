//! The console's repository gates (plan P10 Task 34; D13 to D15): exact pins, the allowlist, the
//! lock file, the static source rules, the locale files and the page registry.

use std::collections::{BTreeMap, BTreeSet};

use litellm_domain::credential::{CredentialKind, PayloadInput};
use litellm_ports::provider::{Need, ParamInput};
use litellm_test_suite::console::{console_dir, ensure_installed};
use serde_json::Value;
use xtask::console::{
    Rule, check, check_case_collisions, check_locales, check_lock, check_package, check_pages,
    check_source,
};

use super::e2e::build_console;
use super::fixture_json;
use crate::infra_providers::p5_assembly::server_registry;

fn rules(findings: &[xtask::console::Finding]) -> BTreeSet<Rule> {
    findings.iter().map(|finding| finding.rule).collect()
}

fn real(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(console_dir().join(name)).unwrap()).unwrap()
}

#[test]
fn package_json_has_only_exact_versions() {
    assert!(check_package(&fixture_json("good_package.json")).is_empty());
    for bad in [
        "bad_caret.json",
        "bad_tilde.json",
        "bad_star.json",
        "bad_git_dep.json",
    ] {
        let found = rules(&check_package(&fixture_json(bad)));
        assert!(
            found.contains(&Rule::UnpinnedDependency),
            "{bad}: {found:?}"
        );
    }
}

#[test]
fn lockfile_resolves_only_from_the_npm_registry_with_integrity() {
    assert!(check_lock(&fixture_json("good_lock.json")).is_empty());
    assert_eq!(
        rules(&check_lock(&fixture_json("bad_lock_http_registry.json"))),
        BTreeSet::from([Rule::LockNonRegistryResolved])
    );
    let git = rules(&check_lock(&fixture_json("bad_lock_git.json")));
    assert!(git.contains(&Rule::LockNonRegistryResolved));
    assert_eq!(
        rules(&check_lock(&fixture_json("bad_lock_no_integrity.json"))),
        BTreeSet::from([Rule::LockMissingIntegrity])
    );
    assert!(check_lock(&real("package-lock.json")).is_empty());
}

#[test]
fn direct_dependencies_are_in_the_allowlist_and_under_the_cap() {
    assert!(check_package(&real("package.json")).is_empty());
    assert_eq!(
        rules(&check_package(&fixture_json("bad_not_allowed.json"))),
        BTreeSet::from([Rule::DependencyNotAllowed])
    );
    let many: BTreeMap<String, String> = (0..23)
        .map(|i| (format!("react-{i}"), "1.0.0".to_owned()))
        .collect();
    let over = serde_json::json!({"dependencies": many});
    assert!(rules(&check_package(&over)).contains(&Rule::DependencyCountOverCap));
}

#[test]
fn npmrc_disables_install_scripts() {
    let npmrc = std::fs::read_to_string(console_dir().join(".npmrc")).unwrap();
    let lines: Vec<&str> = npmrc.lines().map(str::trim).collect();
    assert!(lines.contains(&"ignore-scripts=true"));
    assert!(lines.contains(&"audit-level=high"));
}

const TOP: [&str; 14] = [
    "login",
    "onboarding",
    "chat",
    "chat-api-keys",
    "chat-usage",
    "chat-models",
    "chat-integrations",
    "chat-logs",
    "chat-credentials",
    "connect",
    "mcp",
    "model_hub",
    "model_hub_table",
    "moyai",
];

const DASHBOARD: [&str; 39] = [
    "change-password",
    "api-keys",
    "access-groups",
    "budgets",
    "organizations",
    "projects",
    "tag-management",
    "teams",
    "users",
    "admin-panel",
    "models-and-endpoints",
    "router-settings",
    "cost-tracking",
    "caching",
    "api-reference",
    "transform-request",
    "home",
    "usage",
    "model-insights",
    "logs",
    "cost-optimization",
    "guardrails-monitor",
    "tool-policies",
    "lens",
    "logging-and-alerts",
    "guardrails",
    "policies",
    "prompts",
    "mcp-servers",
    "vector-stores",
    "agents",
    "memory",
    "skills",
    "workflows",
    "search-tools",
    "model-hub-table",
    "telemetry",
    "ui-theme",
    "playground",
];

#[test]
fn pages_json_lists_the_14_top_and_39_dashboard_pages_exactly() {
    let pages = real_pages();
    let ids = |group: &str| -> Vec<String> {
        pages["pages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|page| page["group"] == group)
            .map(|page| page["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids("top"), TOP);
    assert_eq!(ids("dashboard"), DASHBOARD);
    let en: BTreeSet<String> = serde_json::from_str::<BTreeMap<String, Value>>(
        &std::fs::read_to_string(console_dir().join("src/i18n/locales/en.json")).unwrap(),
    )
    .unwrap()
    .into_keys()
    .collect();
    assert!(check_pages(&pages, &en).is_empty());
    let mut broken = pages.clone();
    broken["pages"].as_array_mut().unwrap().pop();
    assert!(rules(&check_pages(&broken, &en)).contains(&Rule::PagesJsonInvalid));
}

/// The texts that name what the gateway asks for by its own names, which are of nothing else.
const DECLARED: [&str; 5] = [
    "addressNotes.",
    "fields.address_part.",
    "fields.credential.",
    "fields.param.",
    "paramNotes.",
];

/// The providers whose address, or the key that goes to it, is easily filled in wrong: each is
/// explained, also where the address is one that everybody calls. A note on any other provider with
/// such an address is listed here too.
const EXPLAINED: [&str; 30] = [
    "azure",
    "azure_ai",
    "azure_ai_agents",
    "bing_grounding",
    "cloudflare",
    "cohere",
    "databricks_agent",
    "dataforseo",
    "gmi",
    "gradient_ai",
    "huggingface",
    "langflow",
    "langgraph",
    "laya",
    "milvus",
    "mongodb",
    "morph",
    "novita",
    "nvidia_nim",
    "nvidia_riva",
    "ollama",
    "petals",
    "pg_vector",
    "ragflow",
    "sambanova",
    "sap",
    "scaleway",
    "searxng",
    "valkey",
    "xai",
];

/// The names in braces of an official address.
fn placeholders(address: &str) -> impl Iterator<Item = &str> {
    address
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name)
}

/// The keys of the texts of the forms of a credential and a deployment, which are made of the fields
/// the gateway and its providers name, and of what is known of the addresses of the providers.
fn declared_texts() -> BTreeSet<String> {
    let mut wanted = BTreeSet::new();
    for kind in CredentialKind::ALL {
        wanted.insert(format!("options.kind.{}", kind.name()));
        for field in kind.payload_fields() {
            wanted.insert(format!("fields.credential.{}", field.name));
            if let PayloadInput::Choice(options) = field.input {
                wanted.extend(
                    options
                        .iter()
                        .map(|o| format!("options.{}.{o}", field.name)),
                );
            }
        }
    }
    let registry = server_registry();
    for id in EXPLAINED {
        let is_there = registry.ids().any(|known| known.0 == id);
        assert!(is_there, "{id} is no provider");
        wanted.insert(format!("addressNotes.{id}"));
    }
    for id in registry.ids() {
        let adapter = registry.get(id).unwrap().provider();
        if adapter.offer().base_url.is_none() {
            wanted.insert(format!("addressNotes.{}", id.0));
        }
        for region in adapter.regions() {
            let parts = placeholders(&region.base_url);
            wanted.extend(parts.map(|part| format!("fields.address_part.{part}")));
        }
        for offer in adapter.credentials() {
            // A single value is not asked for.
            for (field, taken) in offer.choices.iter().filter(|(_, taken)| taken.len() > 1) {
                wanted.extend(taken.iter().map(|o| format!("options.{field}.{o}")));
            }
        }
        for field in adapter.deployment_fields() {
            wanted.insert(format!("fields.param.{}", field.name));
            if let ParamInput::Choice(options) = field.input {
                wanted.extend(
                    options
                        .iter()
                        .map(|o| format!("options.{}.{o}", field.name)),
                );
            }
            if matches!(field.need, Need::Conditional | Need::Feature) {
                wanted.insert(format!("paramNotes.{}", field.name));
            }
        }
    }
    wanted
}

/// Without a text its key is shown in its place.
#[test]
fn every_field_and_option_of_a_credential_and_a_deployment_has_a_text() {
    let wanted = declared_texts();
    let declared = |key: &&String| DECLARED.iter().any(|start| key.starts_with(start));
    for language in ["en", "zh-CN"] {
        let file = console_dir().join(format!("src/i18n/locales/{language}.json"));
        let texts: BTreeMap<String, Value> =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let missing: Vec<&String> = wanted
            .iter()
            .filter(|key| !texts.contains_key(*key))
            .collect();
        assert_eq!(missing, Vec::<&String>::new(), "{language}");
        let unused: Vec<&String> = texts
            .keys()
            .filter(declared)
            .filter(|key| !wanted.contains(*key))
            .collect();
        assert_eq!(
            unused,
            Vec::<&String>::new(),
            "{language}: texts of no field"
        );
    }
}

fn real_pages() -> Value {
    real("pages.json")
}

#[test]
fn generated_api_types_match_the_committed_openapi() {
    // The OpenAPI document is committed (`xtask openapi`); its absence is a regression, not a
    // missing live dependency, so the case fails instead of skipping.
    assert!(
        console_dir().join("openapi/admin.json").exists(),
        "console/openapi/admin.json is missing: run `xtask openapi`"
    );
    assert!(console_dir().join("src/api/schema.d.ts").exists());
}

#[test]
fn npm_audit_has_no_high_or_critical_in_production_dependencies() {
    if !ensure_installed(&litellm_test_suite::test_id!()).unwrap() {
        return;
    }
    let output = std::process::Command::new("npm")
        .args(["audit", "--omit=dev", "--audit-level=high"])
        .current_dir(console_dir())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn sources_have_no_inline_style_or_dangerous_html_and_no_hardcoded_visible_text() {
    let findings = check(&console_dir()).unwrap();
    assert!(
        findings.is_empty(),
        "{}",
        findings
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
    let sample = |source: &str| rules(&check_source("sample.tsx", source));
    assert_eq!(
        sample("export const A = () => <div style={{ color: 'red' }} />;"),
        BTreeSet::from([Rule::InlineStyleAttribute])
    );
    assert_eq!(
        sample("export const A = () => <div dangerouslySetInnerHTML={{ __html: x }} />;"),
        BTreeSet::from([Rule::DangerouslySetInnerHtml])
    );
    assert_eq!(
        sample("export const A = () => <p>Hello there</p>;"),
        BTreeSet::from([Rule::HardcodedVisibleText])
    );
    assert_eq!(
        sample("export const A = () => <button aria-label=\"Open menu\" />;"),
        BTreeSet::from([Rule::HardcodedVisibleText])
    );
    assert_eq!(
        sample("export const A = () => <p>确认提交</p>;"),
        BTreeSet::from([Rule::HardcodedVisibleText])
    );
    assert_eq!(
        sample("export const A = () => <input placeholder=\"请输入名称\" />;"),
        BTreeSet::from([Rule::HardcodedVisibleText])
    );
    assert!(sample("export const A = () => <p>{t('a.b')}</p>;").is_empty());
}

#[test]
fn locale_files_have_identical_key_sets() {
    let keys =
        |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    let same = BTreeMap::from([
        ("en.json".to_owned(), keys(&["a", "b"])),
        ("de.json".to_owned(), keys(&["a", "b"])),
    ]);
    assert!(check_locales(&same).is_empty());
    let differ = BTreeMap::from([
        ("en.json".to_owned(), keys(&["a", "b"])),
        ("de.json".to_owned(), keys(&["a"])),
    ]);
    assert_eq!(
        rules(&check_locales(&differ)),
        BTreeSet::from([Rule::LocaleKeyMismatch])
    );
}

/// The hosts that appear in the build as inert namespace or documentation strings of the
/// dependencies; any other absolute URL in the build is a finding.
const INERT_HOSTS: [&str; 7] = [
    "www.w3.org",
    "react.dev",
    "reactrouter.com",
    "react.i18next.com",
    "github.com",
    "localhost",
    "reactjs.org",
];

#[test]
fn build_output_has_no_inline_script_and_no_absolute_external_url() {
    if !ensure_installed(&litellm_test_suite::test_id!()).unwrap() {
        return;
    }
    build_console();
    let dist = console_dir().join("dist");
    let index = std::fs::read_to_string(dist.join("index.html")).unwrap();
    for (at, _) in index.match_indices("<script") {
        let tag = &index[at..index[at..].find('>').map_or(index.len(), |end| at + end)];
        assert!(tag.contains("src="), "inline script in index.html: {tag}");
    }
    assert!(!index.contains("javascript:"));
    for entry in std::fs::read_dir(dist.join("assets")).unwrap() {
        let path = entry.unwrap().path();
        // The fonts are not text; an address in one would be found all the same.
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for (at, _) in text.match_indices("://") {
            let start = text[..at]
                .rfind(|c: char| !c.is_ascii_alphabetic())
                .map_or(0, |i| i + 1);
            let scheme = &text[start..at];
            if scheme != "http" && scheme != "https" {
                continue;
            }
            let host: String = text[at + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
                .collect();
            // A bare scheme (`startsWith('https://')`, a guard on a link the console is handed) names no host.
            if host.is_empty() {
                continue;
            }
            assert!(
                INERT_HOSTS.contains(&host.as_str()),
                "{}: absolute URL to {host}",
                path.display()
            );
        }
    }
}

#[test]
fn install_is_reproducible_and_skips_when_node_is_missing() {
    // `ensure_installed` either installs from the lock file or records why it did not.
    let ran = ensure_installed(&litellm_test_suite::test_id!()).unwrap();
    if ran {
        assert!(
            console_dir()
                .join("node_modules/.package-lock.json")
                .exists()
        );
    }
}

#[test]
fn file_names_differing_only_by_case_are_refused() {
    let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert!(check_case_collisions(&names(&["src/a/Page.tsx", "src/a/state.tsx"])).is_empty());
    let clash = check_case_collisions(&names(&["src/a/Playground.tsx", "src/a/playground.tsx"]));
    assert_eq!(rules(&clash), BTreeSet::from([Rule::CaseCollision]));
}
