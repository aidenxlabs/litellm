//! What every function of every page does, worked on the page against a real gateway: what the case
//! filled in is what the database holds, and what it set is what the next request meets. Each batch
//! runs one spec file and then holds what ran against what `proof.json` claims for its pages.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use litellm_test_suite::console::{ensure_browser_ready, run_playwright};

use super::desk::Desk;
use super::e2e::build_console;
use super::figures::{Claim, Status, configured, proof, wanting};
use super::gateway_seed::seed_functions;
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

/// Works the pages of `batch` with a gateway of its own, whose settings `more` adds to.
async fn prove(test: &str, batch: &str, more: &[(&str, toml::Value)]) {
    if !ensure_browser_ready(test).unwrap() {
        return;
    }
    build_console();
    let fx = Fixture::new(test);
    let mut config = configured(&fx);
    for (path, value) in more {
        set(&mut config, path, value.clone());
    }
    let server = Arc::new(fx.spawn(test, &config, &[]));
    server.wait_ready(STARTUP).await.unwrap();
    let mut seed = seed_functions(&fx, &server).await;
    let desk = Desk::open(&fx.db.url(), Arc::clone(&server)).await;
    seed["desk"] = desk.url().into();
    let seed = seed.to_string();
    let file = format!("functions-{batch}.spec.ts");
    let run = move || run_playwright(&file, &[("LITELLM_CONSOLE_SEED", seed.as_str())]).unwrap();
    let report = tokio::task::spawn_blocking(run).await.unwrap();
    assert_eq!(report.failed, 0, "{}", report.failures.join("\n\n"));
    assert_eq!(report.skipped, 0);
    let mut lacking = desk.lacking();
    let names = report.names.into_iter();
    let ran: Ran = names
        .map(|name| {
            let found = lacking.remove(&name).unwrap_or_default();
            (name, found)
        })
        .collect();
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
            let more = [$(($path, toml::Value::from($value))),*];
            prove(&litellm_test_suite::test_id!(), $batch, &more).await;
        }
    )+};
}

batches! {
    keys "keys" ["keys.rotation_grace" = "20s"];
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
