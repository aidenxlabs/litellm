//! What every function of every page does, worked on the page against a real gateway: what the case
//! filled in is what the database holds, and what it set is what the next request meets. Each batch
//! runs one spec file and then holds what ran against what `proof.json` claims for its pages.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use litellm_test_suite::console::{ensure_browser_ready, run_playwright};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_test_suite::server::ServerProcess;
use serde_json::{Value, json};

use super::desk::Desk;
use super::e2e::build_console;
use super::figures::{Claim, Status, configured, proof, wanting};
use super::gateway_seed::seed_functions;
use crate::server::p6_wiring::MASTER;
use crate::server::{Fixture, STARTUP, set};

/// The pages each spec file `functions-<name>.spec.ts` works.
const BATCHES: [(&str, &[&str]); 12] = [
    (
        "sign-in",
        &[
            "login",
            "onboarding",
            "change-password",
            "ui-theme",
            "moyai",
            "telemetry",
            "api-reference",
            "transform-request",
        ],
    ),
    (
        "chat",
        &[
            "chat",
            "chat-api-keys",
            "chat-usage",
            "chat-models",
            "chat-integrations",
            "chat-logs",
            "chat-credentials",
            "playground",
            "memory",
            "workflows",
            "lens",
            "home",
        ],
    ),
    (
        "connect",
        &["connect", "mcp", "model_hub", "model_hub_table", "skills"],
    ),
    (
        "keys",
        &[
            "api-keys",
            "access-groups",
            "budgets",
            "tag-management",
            "projects",
        ],
    ),
    ("tenants", &["organizations", "teams", "users"]),
    ("admin-panel", &["admin-panel"]),
    (
        "models",
        &[
            "models-and-endpoints",
            "router-settings",
            "cost-tracking",
            "caching",
        ],
    ),
    (
        "usage",
        &[
            "usage",
            "model-insights",
            "logs",
            "cost-optimization",
            "guardrails-monitor",
            "tool-policies",
        ],
    ),
    ("logging", &["logging-and-alerts"]),
    ("guardrails", &["guardrails", "policies", "prompts"]),
    ("tools", &["mcp-servers", "vector-stores", "search-tools"]),
    ("agents", &["agents", "model-hub-table"]),
];

fn pages_of(batch: &str) -> &'static [&'static str] {
    BATCHES.iter().find(|(name, _)| *name == batch).unwrap().1
}

/// The claims for the functions of `pages`.
fn claims_of(claims: &Claims, pages: &[&str]) -> Claims {
    let claims = claims.iter().filter(|(name, _)| {
        let page = name.split('/').next().unwrap_or_default();
        pages.contains(&page)
    });
    claims
        .map(|(name, claim)| (name.clone(), claim.clone()))
        .collect()
}

type Claims = BTreeMap<String, Claim<String>>;

/// The defects each case found to be there still, by the title of the case; every case that ran and
/// passed is in it.
type Ran = BTreeMap<String, BTreeSet<String>>;

/// Where `claims` and what ran part; empty when they agree. A title is `<page>/<function> <what>`,
/// and a claim names the `<what>`. A case of another suite has `::` in its name: that suite runs it.
fn apart(claims: &Claims, ran: &Ran) -> Vec<String> {
    let mut said = wanting(claims);
    let mut claimed = BTreeSet::new();
    for (name, claim) in claims {
        let mut found = BTreeSet::new();
        for test in claim.tests.iter().filter(|test| !test.contains("::")) {
            let title = format!("{name} {test}");
            match ran.get(&title) {
                Some(lacking) => found.extend(lacking.iter().cloned()),
                None => said.push(format!("{title}: did not run")),
            }
            claimed.insert(title);
        }
        let registered: BTreeSet<String> = claim.defect.iter().cloned().collect();
        if found != registered {
            said.push(format!(
                "{name} is registered with {registered:?} and has {found:?}"
            ));
        }
    }
    let unclaimed = ran.keys().filter(|title| !claimed.contains(*title));
    said.extend(unclaimed.map(|title| format!("{title}: no claim names it")));
    said
}

/// A path in the configuration of the gateway, and what is there.
type Setting = (&'static str, toml::Value);

/// The stand-ins that the settings of a batch point at: they are up before its gateway is.
#[derive(Default)]
struct Ahead {
    /// Where the gateway reads its prices.
    prices: Option<RecordingServer>,
    /// What the console may frame.
    plugin: Option<RecordingServer>,
}

/// A gateway of its own for `test`, whose settings `more` adds to.
async fn opened(fx: &Fixture, test: &str, more: &[Setting]) -> Arc<ServerProcess> {
    build_console();
    let mut config = configured(fx);
    // Nothing outside this machine is read.
    set(&mut config, "public_catalog.offline", true.into());
    for (path, value) in more {
        set(&mut config, path, value.clone());
    }
    let server = Arc::new(fx.spawn(test, &config, &[]));
    server.wait_ready(STARTUP).await.unwrap();
    server
}

/// What ran of the spec file `functions-<name>.spec.ts`, all of which has to pass. It is handed
/// `seed` and the address of `desk`.
async fn worked(desk: &Desk, mut seed: Value, name: &str) -> Ran {
    seed["desk"] = desk.url().into();
    let seed = seed.to_string();
    let file = format!("functions-{name}.spec.ts");
    let run = move || run_playwright(&file, &[("LITELLM_CONSOLE_SEED", seed.as_str())]).unwrap();
    let report = tokio::task::spawn_blocking(run).await.unwrap();
    assert_eq!(report.failed, 0, "{}", report.failures.join("\n\n"));
    assert_eq!(report.skipped, 0);
    let mut lacking = desk.lacking();
    let names = report.names.into_iter();
    names
        .map(|name| {
            let found = lacking.remove(&name).unwrap_or_default();
            (name, found)
        })
        .collect()
}

/// Works the pages of `batch`, with the settings that `more` makes and the stand-ins of `ahead`.
async fn prove(test: &str, batch: &str, more: impl FnOnce(&Fixture) -> Vec<Setting>, ahead: Ahead) {
    if !ensure_browser_ready(test).unwrap() {
        return;
    }
    let fx = Fixture::new(test);
    let server = opened(&fx, test, &more(&fx)).await;
    let mut seed = seed_functions(&fx, &server).await;
    let desk = Desk::open(&fx.db.url(), server).await;
    if let Some(plugin) = ahead.plugin {
        seed["plugin"] = desk.hand_over(plugin);
    }
    if let Some(prices) = ahead.prices {
        // The gateway reads them once when it starts; what a case has it answer is for the case.
        let asked = async {
            while prices.requests().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(STARTUP, asked).await.unwrap();
        seed["catalog_source"] = desk.hand_over(prices);
    }
    let ran = worked(&desk, seed, batch).await;
    let said = apart(&claims_of(&proof().functions, pages_of(batch)), &ran);
    assert_eq!(said, Vec::<String>::new());
}

/// Defines the case of each batch.
macro_rules! batches {
    ($($(#[$doc:meta])* $case:ident $batch:literal [$($path:literal = $value:expr),*];)+) => {$(
        $(#[$doc])*
        #[tokio::test(flavor = "multi_thread")]
        async fn $case() {
            let _heavy = litellm_test_suite::pg::heavy_slot();
            let more = |_: &Fixture| vec![$(($path, toml::Value::from($value))),*];
            prove(&litellm_test_suite::test_id!(), $batch, more, Ahead::default()).await;
        }
    )+};
}

batches! {
    sign_in "sign-in" ["inference.capabilities" = vec!["transform_debug"]];
    chat "chat" [];
    keys "keys" ["keys.rotation_grace" = "20s"];
    tenants "tenants" [];
    usage "usage" [];
    logging "logging" [];
    guardrails "guardrails" ["prompts.sync_interval" = "30s"];
    tools "tools" [
        "mcp.health_check_interval" = "30s",
        "mcp.public_registry.enabled" = true,
        "system.egress_ips" = vec!["203.0.113.7", "203.0.113.8"]
    ];
    agents "agents" ["public_catalog.rate_limit_window" = "10s"];
}

/// The gateway signs tokens of its own, without which it answers no sign-in that comes back to it.
#[tokio::test(flavor = "multi_thread")]
async fn connect() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let more = |fx: &Fixture| {
        vec![
            ("mcp.public_registry.enabled", true.into()),
            ("oauth.signing_keys", fx.oauth_signing_keys("connect")),
            ("public_catalog.rate_limit_window", "10s".into()),
        ]
    };
    let test = litellm_test_suite::test_id!();
    prove(&test, "connect", more, Ahead::default()).await;
}

/// The console may frame a stand-in, and a case says which address it calls from. The secret backend
/// is one that is asked nothing, for it names no reference to test it with.
#[tokio::test(flavor = "multi_thread")]
async fn admin_panel() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let plugin = RecordingServer::start().await.unwrap();
    let origin = plugin.base_url();
    let more = move |_: &Fixture| {
        vec![
            ("console.frame_origins", vec![origin].into()),
            ("search.interception", true.into()),
            ("secrets.aws.region", "us-east-1".into()),
            ("server.trusted_proxies.cidrs", vec!["127.0.0.0/8"].into()),
        ]
    };
    let ahead = Ahead {
        plugin: Some(plugin),
        ..Ahead::default()
    };
    prove(&litellm_test_suite::test_id!(), "admin-panel", more, ahead).await;
}

/// The price catalog comes from a stand-in, which has none until a case gives it one.
#[tokio::test(flavor = "multi_thread")]
async fn models() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let prices = RecordingServer::start().await.unwrap();
    prices.queue(Reply {
        status: 404,
        ..Reply::bytes("text/plain", b"")
    });
    let url = prices.base_url();
    let more = move |_: &Fixture| {
        vec![
            // Room for a few answers: a flush clears Redis only, so a case has to push them out.
            ("cache.l1_capacity_bytes", 1_048_576.into()),
            ("catalog.refresh_enabled", true.into()),
            ("catalog.refresh_url", url.into()),
            ("catalog.refresh_interval", "30days".into()),
            ("catalog.allow_private_cidrs", vec!["127.0.0.0/8"].into()),
        ]
    };
    let ahead = Ahead {
        prices: Some(prices),
        ..Ahead::default()
    };
    prove(&litellm_test_suite::test_id!(), "models", more, ahead).await;
}

/// Nothing is seeded: the gateway has no administrator yet, and the page makes the first one.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_administrator_is_made_on_the_page() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let test = litellm_test_suite::test_id!();
    if !ensure_browser_ready(&test).unwrap() {
        return;
    }
    let fx = Fixture::new(&test);
    let server = opened(&fx, &test, &[]).await;
    let seed = json!({"base_url": server.base_url(), "master_key": MASTER});
    let desk = Desk::open(&fx.db.url(), server).await;
    let ran = worked(&desk, seed, "first-administrator").await;
    let what = [
        "a_refused_attempt_makes_nobody",
        "the_first_administrator_is_made_once",
    ];
    let due = what.map(|what| (format!("login/bootstrap_wizard {what}"), BTreeSet::new()));
    assert_eq!(ran, Ran::from(due));
}

fn claim(status: Status, tests: &[&str], defect: &[&str]) -> Claim<String> {
    let texts = |of: &[&str]| of.iter().map(|text| (*text).to_owned()).collect();
    Claim {
        status,
        tests: texts(tests),
        limits: "against stand-ins".to_owned(),
        defect: texts(defect),
    }
}

fn claims(claim: Claim<String>) -> Claims {
    [("budgets/templates_crud".to_owned(), claim)].into()
}

fn ran(cases: &[(&str, &[&str])]) -> Ran {
    let cases = cases.iter();
    cases
        .map(|(title, lacking)| {
            let lacking = lacking.iter().map(|defect| (*defect).to_owned()).collect();
            ((*title).to_owned(), lacking)
        })
        .collect()
}

#[test]
fn every_page_is_worked_by_one_batch() {
    let functions = proof().functions;
    let pages: BTreeSet<&str> = functions
        .keys()
        .filter_map(|name| name.split('/').next())
        .collect();
    let mut worked: Vec<&str> = BATCHES
        .iter()
        .flat_map(|(_, pages)| *pages)
        .copied()
        .collect();
    worked.sort_unstable();
    assert_eq!(worked, pages.into_iter().collect::<Vec<_>>());
}

#[test]
fn a_claim_and_the_cases_that_ran_agree() {
    let saved = "budgets/templates_crud a_template_is_saved";
    let proven = claims(claim(Status::Proven, &["a_template_is_saved"], &[]));
    assert_eq!(apart(&proven, &ran(&[(saved, &[])])), Vec::<String>::new());
    let elsewhere = claim(Status::Proven, &["app::limits::a_template_is_kept"], &[]);
    assert_eq!(apart(&claims(elsewhere), &ran(&[])), Vec::<String>::new());
    let defective = claims(claim(Status::Defective, &["a_template_is_saved"], &["D29"]));
    let still = ran(&[(saved, &["D29"])]);
    assert_eq!(apart(&defective, &still), Vec::<String>::new());
}

#[test]
fn a_case_that_did_not_run_or_that_nobody_claims_is_named() {
    let proven = claims(claim(Status::Proven, &["a_template_is_saved"], &[]));
    let said = apart(
        &proven,
        &ran(&[("budgets/templates_crud a_template_is_read", &[])]),
    );
    assert_eq!(
        said,
        [
            "budgets/templates_crud a_template_is_saved: did not run",
            "budgets/templates_crud a_template_is_read: no claim names it",
        ]
    );
}

#[test]
fn a_defect_that_is_not_registered_or_is_gone_is_named() {
    let saved = "budgets/templates_crud a_template_is_saved";
    let proven = claims(claim(Status::Proven, &["a_template_is_saved"], &[]));
    let said = apart(&proven, &ran(&[(saved, &["D29"])]));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(r#"with {} and has {"D29"}"#), "{said:?}");
    let defective = claims(claim(Status::Defective, &["a_template_is_saved"], &["D29"]));
    let said = apart(&defective, &ran(&[(saved, &[])]));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(r#"with {"D29"} and has {}"#), "{said:?}");
}
