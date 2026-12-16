//! The machine-checkable copy of design appendix A.1 (plan P5 Task 7, `fixtures/provider_ledger.toml`).
//! Each row is `{ id, family, crate, mode, task, tier, status, deferred_to, note }`; the family and
//! crate columns equal the design's A.1 table, the rest follows plan appendix B.

use std::collections::{BTreeMap, BTreeSet};

use litellm_app::providers::aliases::builtin_aliases;
use litellm_infra_providers_compat::validate::SpecSet;
use litellm_infra_tokenizer::builtin_names;

const TOTAL: usize = 215;
const SPECS_IN_COMPAT: usize = 158;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: String,
    family: String,
    krate: String,
    mode: String,
    tier: String,
    status: String,
    deferred_to: String,
    note: String,
    reason: String,
    live: String,
}

fn ledger() -> Vec<Row> {
    let text =
        std::fs::read_to_string(litellm_test_suite::fixture_path("provider_ledger.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    doc["row"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let field = |name: &str| row[name].as_str().unwrap().to_owned();
            let optional = |name: &str| {
                row.get(name)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned()
            };
            Row {
                id: field("id"),
                family: field("family"),
                krate: field("crate"),
                mode: field("mode"),
                tier: field("tier"),
                status: field("status"),
                deferred_to: field("deferred_to"),
                note: field("note"),
                reason: optional("reason"),
                live: optional("live"),
            }
        })
        .collect()
}

fn design_a1() -> Vec<(String, String, String)> {
    let path = litellm_test_suite::workspace_root()
        .join("docs/superpowers/specs/2026-10-31-rust-rewrite-design.md");
    let text = std::fs::read_to_string(path).unwrap();
    let start = text.find("### A.1 Provider").unwrap();
    text[start..]
        .lines()
        .skip(1)
        .take_while(|line| !line.starts_with("### A.2"))
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            (cells.len() == 10).then(|| {
                (
                    cells[1].trim_matches('`').to_owned(),
                    cells[2].to_owned(),
                    cells[6].to_owned(),
                )
            })
        })
        .collect()
}

fn registered_spec_ids() -> Vec<String> {
    let set = SpecSet::builtin(&builtin_names(), &litellm_infra_providers_openai::QUIRKS).unwrap();
    set.iter()
        .flat_map(|spec| {
            std::iter::once(spec.spec().id.clone()).chain(spec.spec().aliases.iter().cloned())
        })
        .collect()
}

fn unledgered(rows: &[Row], registered: &[String]) -> Vec<String> {
    let implemented: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row.status == "implemented")
        .map(|row| row.id.as_str())
        .collect();
    registered
        .iter()
        .filter(|id| !implemented.contains(id.as_str()))
        .cloned()
        .collect()
}

fn unregistered_compat_rows(rows: &[Row], registered: &[String]) -> Vec<String> {
    let registered: BTreeSet<&str> = registered.iter().map(String::as_str).collect();
    rows.iter()
        .filter(|row| row.status == "implemented" && row.krate == "infra-providers-compat")
        .filter(|row| !registered.contains(row.id.as_str()))
        .map(|row| row.id.clone())
        .collect()
}

#[test]
fn ledger_ids_are_unique_and_total_215() {
    let rows = ledger();
    assert_eq!(rows.len(), TOTAL);
    let ids: BTreeSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids.len(), TOTAL);
}

#[test]
fn every_registered_builtin_spec_id_is_in_the_ledger_as_implemented() {
    let rows = ledger();
    let registered = registered_spec_ids();
    assert!(!registered.is_empty());
    assert_eq!(unledgered(&rows, &registered), Vec::<String>::new());
    let mut extra = registered;
    extra.push("a_spec_the_ledger_never_heard_of".to_owned());
    assert_eq!(
        unledgered(&rows, &extra),
        ["a_spec_the_ledger_never_heard_of"]
    );
}

#[test]
fn every_implemented_ledger_row_has_a_registered_adapter_or_spec() {
    let rows = ledger();
    let registered = registered_spec_ids();
    assert_eq!(
        unregistered_compat_rows(&rows, &registered),
        Vec::<String>::new()
    );
    let mut marked = rows.clone();
    marked.iter_mut().find(|row| row.id == "groq").unwrap().id = "groq_without_a_spec".to_owned();
    assert_eq!(
        unregistered_compat_rows(&marked, &registered),
        ["groq_without_a_spec"]
    );
}

#[test]
fn deferred_rows_name_the_owning_phase() {
    for row in ledger() {
        if row.mode == "deferred" {
            assert_eq!(row.status, "n/a", "{}", row.id);
            assert!(
                ["P4", "P7", "P9"].contains(&row.deferred_to.as_str()),
                "{}: {:?}",
                row.id,
                row.deferred_to
            );
        } else {
            assert!(row.deferred_to.is_empty(), "{}", row.id);
            assert_ne!(row.status, "n/a", "{}", row.id);
        }
    }
}

#[test]
fn ledger_tier_is_one_of_t0_to_t3_or_dash() {
    for row in ledger() {
        assert!(
            ["T0", "T1", "T2", "T3", "-"].contains(&row.tier.as_str()),
            "{}: {:?}",
            row.id,
            row.tier
        );
    }
}

#[test]
fn ledger_matches_the_design_a1_table_row_for_row() {
    let design = design_a1();
    assert_eq!(design.len(), TOTAL);
    let ledger: Vec<(String, String, String)> = ledger()
        .into_iter()
        .map(|row| (row.id, row.family, row.krate))
        .collect();
    assert_eq!(ledger, design);
}

#[test]
fn compat_crate_spec_count_matches_the_ledger() {
    let rows = ledger();
    let mut by_crate: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        *by_crate.entry(row.krate.as_str()).or_default() += 1;
    }
    assert_eq!(by_crate["infra-providers-compat"], SPECS_IN_COMPAT);
}

#[test]
fn implemented_native_rows_are_exactly_the_adapters_the_crates_register() {
    let aliases: Vec<String> = builtin_aliases()
        .into_iter()
        .flat_map(|declared| declared.aliases)
        .collect();
    let registered: BTreeSet<&str> = BTreeSet::from([
        litellm_infra_providers_agents::a2a::PROVIDER_ID,
        litellm_infra_providers_agents::platforms::LANGGRAPH_ID,
        litellm_infra_providers_agents::platforms::LANGFLOW_ID,
        litellm_infra_providers_agents::platforms::DATABRICKS_AGENT_ID,
        litellm_infra_providers_agents::microsoft_365_copilot::PROVIDER_ID,
        litellm_infra_providers_native::ollama::PROVIDER_ID,
        litellm_infra_providers_anthropic::PROVIDER_ID,
        litellm_infra_providers_anthropic::text::PROVIDER_ID,
        litellm_infra_providers_openai::OPENAI_ID,
        litellm_infra_providers_openai::AZURE_ID,
        litellm_infra_providers_openai::PG_VECTOR_ID,
        litellm_infra_providers_google::gemini::PROVIDER_ID,
        litellm_infra_providers_google::vertex::PROVIDER_ID,
        litellm_infra_providers_aws::PROVIDER_ID,
        litellm_infra_providers_aws::POLLY_ID,
        litellm_infra_providers_aws::DECIDER_ID,
        litellm_infra_providers_aws::AGENTCORE_ID,
        litellm_infra_providers_aws::TEXTRACT_ID,
        litellm_infra_providers_azure_ai::PROVIDER_ID,
        litellm_infra_providers_azure_ai::bing_grounding::PROVIDER_ID,
        litellm_infra_providers_native::cohere::PROVIDER_ID,
        litellm_infra_providers_native::manus::PROVIDER_ID,
        litellm_infra_providers_native::petals::PROVIDER_ID,
        litellm_infra_providers_native::replicate::PROVIDER_ID,
        litellm_infra_providers_native::triton::PROVIDER_ID,
        litellm_infra_providers_native::nlp_cloud::PROVIDER_ID,
        litellm_infra_providers_native::predibase::PROVIDER_ID,
        litellm_infra_providers_native::oci::PROVIDER_ID,
        litellm_infra_providers_native::sagemaker::PROVIDER_ID,
        litellm_infra_providers_native::sap::PROVIDER_ID,
        litellm_infra_providers_native::watsonx::PROVIDER_ID,
        litellm_infra_providers_native::watsonx::TEXT_PROVIDER_ID,
        litellm_infra_providers_native::gigachat::PROVIDER_ID,
        litellm_infra_providers_native::reducto::PROVIDER_ID,
        litellm_infra_providers_native::scaledown::PROVIDER_ID,
        litellm_infra_providers_media::riva::PROVIDER_ID,
        litellm_infra_providers_aws::SAGEMAKER_CHAT_ID,
        litellm_infra_providers_aws::SAGEMAKER_NOVA_ID,
        litellm_infra_providers_aws::S3_VECTORS_ID,
        litellm_infra_providers_vector::MONGODB_ID,
        litellm_infra_providers_vector::OPENSEARCH_ID,
        litellm_infra_providers_vector::VALKEY_ID,
        litellm_infra_providers_vector::MILVUS_ID,
    ]);
    let registered: BTreeSet<&str> = registered
        .into_iter()
        .chain(aliases.iter().map(String::as_str))
        .collect();
    let rows = ledger();
    let implemented: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row.status == "implemented" && row.krate != "infra-providers-compat")
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(implemented, registered);
}

const STATUSES: [&str; 4] = ["implemented", "not_implemented", "deferred", "n/a"];

/// The phase-exit rule of the ledger: no row is still `not_started`, a row that is not implemented
/// or is deferred says why, and a row that is neither carries no reason.
fn phase_exit_errors(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| {
            let status = row.status.as_str();
            let problem = if !STATUSES.contains(&status) {
                Some("status is not one of the phase-exit vocabulary")
            } else if ["not_implemented", "deferred"].contains(&status)
                && row.reason.trim().is_empty()
            {
                Some("has no reason")
            } else if !["not_implemented", "deferred"].contains(&status) && !row.reason.is_empty() {
                Some("carries a reason it should not")
            } else {
                None
            };
            problem.map(|problem| format!("{}: {problem}", row.id))
        })
        .collect()
}

#[test]
fn ledger_has_no_not_started_rows_at_phase_exit() {
    let rows = ledger();
    assert_eq!(phase_exit_errors(&rows), Vec::<String>::new());
    let mut started = rows.clone();
    started
        .iter_mut()
        .find(|row| row.id == "tavily")
        .unwrap()
        .status = "not_started".to_owned();
    assert_eq!(
        phase_exit_errors(&started),
        ["tavily: status is not one of the phase-exit vocabulary"]
    );
    // Every row is implemented or n/a since rulings 220 and 223, so the silent rows are made here.
    let mut silent = rows.clone();
    let row = &mut silent[0];
    let id = row.id.clone();
    row.status = "not_implemented".to_owned();
    row.reason.clear();
    assert_eq!(phase_exit_errors(&silent), [format!("{id}: has no reason")]);
    let mut gone = rows;
    let row = &mut gone[1];
    let id = row.id.clone();
    row.status = "deferred".to_owned();
    row.reason = "  ".to_owned();
    assert_eq!(phase_exit_errors(&gone), [format!("{id}: has no reason")]);
}

fn live_errors(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.status == "implemented")
        .filter(|row| !(row.live.starts_with("e2e::") || row.live.starts_with("exception: ")))
        .map(|row| row.id.clone())
        .collect()
}

#[test]
fn every_implemented_row_has_a_live_test_name_or_a_recorded_exception() {
    let rows = ledger();
    assert_eq!(live_errors(&rows), Vec::<String>::new());
    let mut broken = rows;
    broken
        .iter_mut()
        .find(|row| row.id == "tavily")
        .unwrap()
        .live
        .clear();
    assert_eq!(live_errors(&broken), ["tavily"]);
}

#[test]
fn ledger_family_counts_match_the_design_statistics_line() {
    let path = litellm_test_suite::workspace_root()
        .join("docs/superpowers/specs/2026-10-31-rust-rewrite-design.md");
    let text = std::fs::read_to_string(path).unwrap();
    let line = text
        .lines()
        .find(|line| line.starts_with("家族统计："))
        .unwrap()
        .trim_start_matches("家族统计：")
        .trim_end_matches('。');
    let stated: BTreeMap<&str, usize> = line
        .split('，')
        .map(|part| {
            let (name, count) = part.rsplit_once(' ').unwrap();
            (name, count.parse().unwrap())
        })
        .collect();
    let mut counted: BTreeMap<&str, usize> = BTreeMap::new();
    let rows = ledger();
    for row in &rows {
        *counted.entry(row.family.as_str()).or_default() += 1;
    }
    assert_eq!(counted, stated);
    assert_eq!(counted.values().sum::<usize>(), TOTAL);
}

/// One `[[family]]` row of the ledger: an endpoint family of the reference the provider rows do
/// not list, with its disposition ([协调方按推荐裁定 2026-12-07：ruling 142]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FamilyRow {
    family: String,
    provider: String,
    status: String,
    evidence: String,
    reason: String,
}

const FAMILY_STATUSES: [&str; 3] = ["implemented", "n/a", "not_implemented"];

fn family_rows() -> Vec<FamilyRow> {
    let text =
        std::fs::read_to_string(litellm_test_suite::fixture_path("provider_ledger.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    doc["family"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let text = |name: &str| {
                row.get(name)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned()
            };
            FamilyRow {
                family: text("family"),
                provider: text("provider"),
                status: text("status"),
                evidence: text("evidence"),
                reason: text("reason"),
            }
        })
        .collect()
}

/// The `(family, provider, status)` rows of design table A.1.F, `不适用` read as `n/a`.
fn design_family_table() -> Vec<(String, String, String)> {
    let path = litellm_test_suite::workspace_root()
        .join("docs/superpowers/specs/2026-10-31-rust-rewrite-design.md");
    let text = std::fs::read_to_string(path).unwrap();
    let start = text.find("#### A.1.F").unwrap();
    text[start..]
        .lines()
        .take_while(|line| !line.starts_with("### A.2"))
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            let status = match cells[3] {
                "不适用" => "n/a",
                other => other,
            };
            (
                cells[1].trim_matches('`').to_owned(),
                cells[2].trim_matches('`').to_owned(),
                status.to_owned(),
            )
        })
        .collect()
}

fn family_errors(families: &[FamilyRow], providers: &BTreeSet<String>) -> Vec<String> {
    families
        .iter()
        .filter_map(|row| {
            let implemented = row.status == "implemented";
            let problem = if !FAMILY_STATUSES.contains(&row.status.as_str()) {
                Some("status is not implemented, n/a or not_implemented")
            } else if !providers.contains(&row.provider) {
                Some("names no ledger provider")
            } else if implemented && (row.evidence.trim().is_empty() || !row.reason.is_empty()) {
                Some("is implemented without evidence or with a reason")
            } else if !implemented && (row.reason.trim().is_empty() || !row.evidence.is_empty()) {
                Some("is not implemented without a reason or with evidence")
            } else {
                None
            };
            problem.map(|problem| format!("{}: {problem}", row.family))
        })
        .collect()
}

#[test]
fn every_family_row_matches_the_design_family_table_and_names_a_ledger_provider() {
    let families = family_rows();
    let providers: BTreeSet<String> = ledger().into_iter().map(|row| row.id).collect();
    assert_eq!(family_errors(&families, &providers), Vec::<String>::new());
    let unique: BTreeSet<&str> = families.iter().map(|row| row.family.as_str()).collect();
    assert_eq!(unique.len(), families.len(), "a family has one disposition");
    let ledgered: BTreeSet<(String, String, String)> = families
        .iter()
        .map(|row| (row.family.clone(), row.provider.clone(), row.status.clone()))
        .collect();
    let designed: BTreeSet<(String, String, String)> = design_family_table().into_iter().collect();
    assert_eq!(ledgered, designed);

    // Every family is implemented or n/a since ruling 153, so the silent row is made here: a
    // not_implemented row with neither a reason nor evidence.
    let mut silent = families.clone();
    let row = &mut silent[0];
    let family = row.family.clone();
    row.status = "not_implemented".to_owned();
    row.reason.clear();
    row.evidence.clear();
    assert_eq!(
        family_errors(&silent, &providers),
        [format!(
            "{family}: is not implemented without a reason or with evidence"
        )]
    );
    let mut stray = families;
    stray[0].provider = "no_such_provider".to_owned();
    let family = stray[0].family.clone();
    assert_eq!(
        family_errors(&stray, &providers),
        [format!("{family}: names no ledger provider")]
    );
}

#[test]
fn every_family_live_evidence_is_a_live_debt() {
    let debts = std::fs::read_to_string(
        litellm_test_suite::workspace_root().join("docs/parity/live_debts.toml"),
    )
    .unwrap();
    for row in family_rows()
        .iter()
        .filter(|row| row.evidence.starts_with("e2e::"))
    {
        assert!(
            debts.contains(&format!("test = \"{}\"", row.evidence)),
            "{}: {} is not in live_debts.toml",
            row.family,
            row.evidence
        );
    }
}

#[test]
fn every_ledger_crate_is_a_workspace_member_and_every_na_row_says_where_it_went() {
    let crates = litellm_test_suite::workspace_root().join("crates");
    for row in ledger() {
        assert!(
            crates.join(&row.krate).join("Cargo.toml").is_file(),
            "{}: crate {} is not a workspace member",
            row.id,
            row.krate
        );
        if row.status == "n/a" {
            assert!(
                !row.note.trim().is_empty(),
                "{}: an n/a row needs a note",
                row.id
            );
        }
    }
}

/// The endpoint abbreviations of design A.1 that name a provider port, with the port that serves
/// each ([协调方按推荐裁定 2026-12-07：ruling 179]). `pt`, `agent`, `a2a`, `sandbox`, `ragi`, `ragq` and
/// `model_router` are served by the passthrough table, the agent registry, the sandbox runner and the
/// RAG pipeline, each with its own gate, so this one does not read them.
const PORT_ENDPOINTS: [&str; 31] = [
    "chat",
    "msg",
    "resp",
    "tc",
    "emb",
    "ct",
    "model_info",
    "gc",
    "int",
    "img",
    "imgedit",
    "imgvar",
    "stt",
    "tts",
    "rerank",
    "ocr",
    "search",
    "mod",
    "rt",
    "video",
    "batch",
    "files",
    "ft",
    "vs",
    "vsf",
    "cont",
    "asst",
    "evals",
    "skills",
    "dec",
    "extr",
];

/// Whether `ports` serve the A.1 endpoint `endpoint` (one of [`PORT_ENDPOINTS`]).
fn serves(ports: &litellm_ports::provider::ProviderPorts, endpoint: &str) -> bool {
    let f = &ports.families;
    match endpoint {
        "chat" => ports.chat.is_some(),
        "msg" => ports.messages.is_some(),
        "resp" => ports.responses.is_some(),
        "tc" => ports.completions.is_some(),
        "emb" => ports.embeddings.is_some(),
        "ct" => ports.count_tokens.is_some(),
        "model_info" => ports.models.is_some(),
        "gc" => f.gemini_generate.is_some(),
        "int" => f.interactions.is_some(),
        "img" | "imgedit" | "imgvar" => f.images.is_some(),
        "stt" | "tts" => f.audio.is_some(),
        "rerank" => f.rerank.is_some(),
        "ocr" => f.ocr.is_some(),
        "search" => f.search.is_some(),
        "mod" => f.moderations.is_some(),
        "rt" => f.realtime.is_some(),
        "video" => f.video.is_some(),
        "batch" => f.batches.is_some(),
        "files" => f.files.is_some(),
        "ft" => f.fine_tuning.is_some(),
        "vs" | "vsf" => f.vector_stores.is_some(),
        "cont" => f.containers.is_some(),
        "asst" => f.assistants.is_some(),
        "evals" => f.evals.is_some(),
        "skills" => f.skills.is_some(),
        "dec" => f.decisions.is_some(),
        "extr" => f.extraction.is_some(),
        _ => false,
    }
}

/// The port endpoints a cell of the A.1 native endpoint column lists: the text outside parentheses
/// (`（…）` and `(…)`, which hold notes), split at commas, each item read as the abbreviation it starts
/// with (`messages` is `msg`). Words that are not an abbreviation (`context caching`) are notes too.
fn listed_endpoints(cell: &str) -> Vec<String> {
    let mut depth = 0_u32;
    let mut outside = String::new();
    for ch in cell.chars() {
        match ch {
            '（' | '(' => depth += 1,
            '）' | ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => outside.push(ch),
            _ => {}
        }
    }
    outside
        .split([',', '，', '、'])
        .filter_map(|item| {
            let word: String = item
                .trim()
                .chars()
                .take_while(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '_')
                .collect();
            let word = if word == "messages" {
                "msg".to_owned()
            } else {
                word
            };
            PORT_ENDPOINTS.contains(&word.as_str()).then_some(word)
        })
        .collect()
}

/// The `(provider, native endpoint column)` cells of design A.1.
fn design_a1_endpoints() -> Vec<(String, String)> {
    let path = litellm_test_suite::workspace_root()
        .join("docs/superpowers/specs/2026-10-31-rust-rewrite-design.md");
    let text = std::fs::read_to_string(path).unwrap();
    let start = text.find("### A.1 Provider").unwrap();
    text[start..]
        .lines()
        .skip(1)
        .take_while(|line| !line.starts_with("### A.2"))
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            (cells.len() == 10)
                .then(|| (cells[1].trim_matches('`').to_owned(), cells[3].to_owned()))
        })
        .collect()
}

/// The provider id a ledger row is registered under: its own, or the id it is an alias of.
fn registered_id(id: &str) -> String {
    let specs =
        SpecSet::builtin(&builtin_names(), &litellm_infra_providers_openai::QUIRKS).unwrap();
    builtin_aliases()
        .into_iter()
        .map(|declared| (declared.provider.0, declared.aliases))
        .chain(
            specs
                .iter()
                .map(|spec| (spec.spec().id.clone(), spec.spec().aliases.clone())),
        )
        .find(|(_, aliases)| aliases.iter().any(|alias| alias == id))
        .map_or_else(|| id.to_owned(), |(provider, _)| provider)
}

/// The `(provider row, endpoint)` pairs an implemented A.1 row lists that no port of its provider
/// serves in `registry`.
fn unserved_endpoints(
    registry: &litellm_ports::provider::ProviderRegistry,
) -> BTreeSet<(String, String)> {
    let implemented: BTreeSet<String> = ledger()
        .into_iter()
        .filter(|row| row.status == "implemented")
        .map(|row| row.id)
        .collect();
    design_a1_endpoints()
        .into_iter()
        .filter(|(id, _)| implemented.contains(id))
        .flat_map(|(id, cell)| {
            let ports = registry
                .get(&litellm_ports::provider::ProviderId(registered_id(&id)))
                .unwrap_or_else(|| panic!("{id}: implemented but not registered"))
                .clone();
            listed_endpoints(&cell)
                .into_iter()
                .filter(|endpoint| !serves(&ports, endpoint))
                .map(|endpoint| (id.clone(), endpoint))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// One `[[endpoint]]` row of the ledger: the disposition of an endpoint no port serves.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EndpointRow {
    provider: String,
    endpoint: String,
    disposition: String,
}

fn endpoint_rows() -> Vec<EndpointRow> {
    let text =
        std::fs::read_to_string(litellm_test_suite::fixture_path("provider_ledger.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    doc["endpoint"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let text = |name: &str| row[name].as_str().unwrap().to_owned();
            EndpointRow {
                provider: text("provider"),
                endpoint: text("endpoint"),
                disposition: text("disposition"),
            }
        })
        .collect()
}

/// The ids of the recorded user decisions (`### UD-<n>` headings of
/// `docs/superpowers/ud-decisions-recovered-2026-11-30.md`), which a `user UD-<n>` disposition may
/// cite ([协调方按推荐裁定 2026-12-07：ruling 201]).
fn user_decisions() -> BTreeSet<u32> {
    let path = litellm_test_suite::workspace_root()
        .join("docs/superpowers/ud-decisions-recovered-2026-11-30.md");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("### UD-"))
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

/// What is wrong between the unserved endpoints and their dispositions: an unserved endpoint
/// without a row, a row for an endpoint that is served (stale), a row twice, a disposition outside
/// the vocabulary (a `user UD-<n>` citing no recorded user decision included), and a `served_by`
/// provider whose ports do not serve the endpoint.
fn endpoint_errors(
    unserved: &BTreeSet<(String, String)>,
    rows: &[EndpointRow],
    registry: &litellm_ports::provider::ProviderRegistry,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    let decisions = user_decisions();
    for row in rows {
        let key = (row.provider.clone(), row.endpoint.clone());
        let name = format!("{}:{}", row.provider, row.endpoint);
        if !seen.insert(key.clone()) {
            errors.push(format!("{name}: listed twice"));
        }
        if !unserved.contains(&key) {
            errors.push(format!("{name}: served, the row is stale"));
        }
        let disposition = row.disposition.as_str();
        let valid = disposition == "design_gap"
            || disposition
                .strip_prefix("ruling ")
                .is_some_and(|n| n.parse::<u32>().is_ok())
            || disposition
                .strip_prefix("waiver ")
                .is_some_and(|waiver| !waiver.trim().is_empty())
            || disposition
                .strip_prefix("user UD-")
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| decisions.contains(&n))
            || disposition.strip_prefix("served_by ").is_some_and(|other| {
                registry
                    .get(&litellm_ports::provider::ProviderId(registered_id(other)))
                    .is_some_and(|ports| serves(ports, &row.endpoint))
            });
        if !valid {
            errors.push(format!(
                "{name}: disposition {disposition:?} is not one of the vocabulary"
            ));
        }
    }
    for (provider, endpoint) in unserved {
        if !seen.contains(&(provider.clone(), endpoint.clone())) {
            errors.push(format!(
                "{provider}:{endpoint}: listed in A.1, served by no port, no disposition"
            ));
        }
    }
    errors
}

#[test]
fn every_listed_endpoint_of_an_implemented_row_is_served_or_has_a_disposition() {
    let registry = crate::infra_providers::p5_assembly::server_registry();
    let unserved = unserved_endpoints(&registry);
    let rows = endpoint_rows();
    assert_eq!(
        endpoint_errors(&unserved, &rows, &registry),
        Vec::<String>::new()
    );
    // Rulings 176 to 178: these endpoints are served, so they need no disposition.
    for (provider, endpoint) in [("xai", "rt"), ("xai", "search"), ("vertex_ai", "rt")] {
        assert!(
            !unserved.contains(&(provider.to_owned(), endpoint.to_owned())),
            "{provider}:{endpoint}"
        );
    }
    let mut dropped = rows.clone();
    let row = dropped.remove(0);
    assert_eq!(
        endpoint_errors(&unserved, &dropped, &registry),
        [format!(
            "{}:{}: listed in A.1, served by no port, no disposition",
            row.provider, row.endpoint
        )]
    );
    let mut stale = rows.clone();
    stale.push(EndpointRow {
        provider: "xai".to_owned(),
        endpoint: "rt".to_owned(),
        disposition: "design_gap".to_owned(),
    });
    assert_eq!(
        endpoint_errors(&unserved, &stale, &registry),
        ["xai:rt: served, the row is stale"]
    );
    let mut vague = rows;
    vague[0].disposition = "accepted".to_owned();
    assert_eq!(
        endpoint_errors(&unserved, &vague, &registry),
        [format!(
            "{}:{}: disposition \"accepted\" is not one of the vocabulary",
            vague[0].provider, vague[0].endpoint
        )]
    );
}

#[test]
fn a1_endpoint_cells_are_read_outside_their_notes() {
    assert_eq!(
        listed_endpoints(
            "chat, msg（Claude）, ct（Claude）, search（bing_grounding）, pt, messages"
        ),
        ["chat", "msg", "ct", "search", "msg"]
    );
    assert_eq!(
        listed_endpoints("tts（AVA，SSML 请求体；pt 不声明）, rt, context caching"),
        ["tts", "rt"]
    );
    assert_eq!(
        listed_endpoints("a2a, agent, ragi/ragq"),
        Vec::<String>::new()
    );
}

/// [协调方按推荐裁定 2026-12-07：ruling 201] A disposition may cite a recorded user decision as
/// `user UD-<n>`: gemini ct cites UD-29 (Gemini countTokens is the gateway's count); an id that
/// is not recorded, or not a number, is outside the vocabulary.
#[test]
fn a_disposition_cites_a_recorded_user_decision_and_an_unknown_one_fails() {
    let registry = crate::infra_providers::p5_assembly::server_registry();
    let unserved = unserved_endpoints(&registry);
    let rows = endpoint_rows();
    let gemini = rows
        .iter()
        .position(|row| row.provider == "gemini" && row.endpoint == "ct")
        .unwrap();
    assert_eq!(rows[gemini].disposition, "user UD-29");
    assert!(user_decisions().contains(&29));
    assert_eq!(
        endpoint_errors(&unserved, &rows, &registry),
        Vec::<String>::new()
    );
    for cited in ["user UD-9999", "user UD-x", "user UD-", "user 29"] {
        let mut changed = rows.clone();
        changed[gemini].disposition = cited.to_owned();
        assert_eq!(
            endpoint_errors(&unserved, &changed, &registry),
            [format!(
                "gemini:ct: disposition {cited:?} is not one of the vocabulary"
            )],
            "{cited}"
        );
    }
}

/// [协调方按推荐裁定 2026-12-07：ruling 196] featherless_ai and hyperbolic have no text completion
/// port (vendor evidence in their specs): a text completion request reaches them through the B7a
/// chat bridge, which is the disposition of their `tc` rows.
#[test]
fn featherless_ai_and_hyperbolic_text_completion_goes_through_the_chat_bridge() {
    let registry = crate::infra_providers::p5_assembly::server_registry();
    let rows = endpoint_rows();
    for provider in ["featherless_ai", "hyperbolic"] {
        let ports = registry
            .get(&litellm_ports::provider::ProviderId(provider.to_owned()))
            .unwrap();
        assert!(
            ports.completions.is_none() && ports.chat.is_some(),
            "{provider}"
        );
        let target = crate::infra_providers::wire::Target::new(
            provider,
            "https://upstream.example/v1",
            "upstream-model",
        );
        let native = ports.provider().capabilities(&target.view()).native;
        assert_eq!(
            litellm_app::bridge::select_target(
                litellm_ports::provider::Protocol::TextCompletion,
                native
            ),
            Some((
                litellm_ports::provider::Protocol::Chat,
                Some(litellm_app::bridge::Bridge::B7a)
            )),
            "{provider}"
        );
        assert!(
            rows.contains(&EndpointRow {
                provider: provider.to_owned(),
                endpoint: "tc".to_owned(),
                disposition: "ruling 196".to_owned(),
            }),
            "{provider}"
        );
    }
}
