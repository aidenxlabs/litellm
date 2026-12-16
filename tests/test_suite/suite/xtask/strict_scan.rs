use std::path::PathBuf;

use ::xtask::refusal_codes::{
    CODE_FN_NOT_WIRE, COST_BOUND_FILE, REGISTRY_FILE, RESERVED_CODES_FILE, UNTESTED_ALLOWLIST,
};
use ::xtask::strict_scan::{
    ACTOR_SCOPE_HELPER_ALLOWLIST, CLAMP_ALLOWLIST, CRATE_ENV_READ_CALLS, CRATE_ENV_READS,
    ENV_ALLOWLIST, IS_ERR_ONLY_ALLOWLIST, REFUSAL_REASON_ALLOWLIST, SCENARIO_SLEEP_MARKER,
    SKIP_ID_ALLOWLIST, ScanRule, scan,
};
use litellm_test_suite::{dist_dir, workspace_root};

const IGNORE: &str = concat!("#[", "ignore");
const ENV_VAR: &str = concat!("std::env::", "var(\"X\")");
const ENV_VAR_OS: &str = concat!("std::env::", "var_os(NAME)");
const ENV_VARS: &str = concat!("std::env::", "vars()");
const ENV_VARS_OS: &str = concat!("std::env::", "vars_os()");
const SKIP_FILE: &str = concat!("skipped", ".tsv");
const QUERY: &str = concat!("sqlx::query", "!(");
const QUERY_AS: &str = concat!("sqlx::query_as", "!(");
const QUERY_SCALAR: &str = concat!("sqlx::query_scalar", "!(");

fn fixture(case: &str, files: &[(&str, String)]) -> PathBuf {
    let root = dist_dir(case).unwrap();
    for entry in ["crates", "tests", "xtask"] {
        std::fs::remove_dir_all(root.join(entry)).ok();
    }
    for (rel, body) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    root
}

fn rules(root: &PathBuf) -> Vec<(String, usize, ScanRule)> {
    scan(root)
        .unwrap()
        .into_iter()
        .map(|v| {
            let rel = v
                .path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            (rel, v.line, v.rule)
        })
        .collect()
}

#[test]
fn ignore_attribute_is_rejected() {
    let root = fixture(
        "strict_scan_ignore",
        &[(
            "xtask/src/a.rs",
            format!("fn ok() {{}}\n{IGNORE}]\n#[test]\nfn t() {{}}\n"),
        )],
    );
    assert_eq!(
        rules(&root),
        [("xtask/src/a.rs".to_owned(), 2, ScanRule::IgnoreAttribute)]
    );
}

#[test]
fn ignore_attribute_in_a_trailing_comment_is_rejected() {
    let root = fixture(
        "strict_scan_ignore_comment",
        &[(
            "tests/test_suite/suite/a.rs",
            format!("fn ok() {{}} // {IGNORE}]\n"),
        )],
    );
    assert_eq!(rules(&root).len(), 1);
}

#[test]
fn env_reads_through_a_constant_are_rejected_outside_the_allowlist() {
    let root = fixture(
        "strict_scan_env",
        &[(
            "tests/test_suite/suite/a.rs",
            format!(
                "const V: &str = \"X\";\nfn f() {{ let _ = {ENV_VAR}; let _ = {ENV_VAR_OS}; }}\n"
            ),
        )],
    );
    assert_eq!(
        rules(&root),
        [(
            "tests/test_suite/suite/a.rs".to_owned(),
            2,
            ScanRule::DirectEnvRead
        )]
    );
}

#[test]
fn an_allowlisted_file_may_make_only_its_listed_reads() {
    let (allowed, call, reason) = ENV_ALLOWLIST[0];
    assert!(!reason.is_empty());
    let listed = format!("fn f() {{ let _ = std::{call}; }}\n");
    let root = fixture("strict_scan_env_allowed", &[(allowed, listed.clone())]);
    assert!(rules(&root).is_empty());
    // Another variable in the same file is a violation: the allowlist is per call, not per file.
    let root = fixture(
        "strict_scan_env_allowed_other",
        &[(
            allowed,
            format!("{listed}fn g() {{ let _ = {ENV_VAR}; }}\n"),
        )],
    );
    assert_eq!(
        rules(&root),
        [(allowed.to_owned(), 2, ScanRule::DirectEnvRead)]
    );
}

#[test]
fn every_allowlist_entry_names_a_call_and_a_reason() {
    assert!(ENV_ALLOWLIST.iter().all(|(path, call, reason)| {
        !path.is_empty() && call.starts_with("env::") && !reason.trim().is_empty()
    }));
}

/// Ruling 248: no test fixture and no `xtask` command reads a setting from the environment. The
/// scan of the repository finds no environment read beyond the allowlists, every allowlisted call
/// is still made by its file, and none of them names a `LITELLM_` variable or sits in a file that
/// reads the settings.
#[test]
fn the_repository_reads_no_setting_from_the_environment() {
    let root = workspace_root();
    let reads: Vec<String> = scan(&root)
        .unwrap()
        .into_iter()
        .filter(|violation| violation.rule == ScanRule::DirectEnvRead)
        .map(|violation| format!("{}:{}", violation.path.display(), violation.line))
        .collect();
    assert!(reads.is_empty(), "environment reads: {reads:?}");
    let settings_readers = [
        "tests/test_suite/src/env.rs",
        "tests/test_suite/src/live.rs",
        "xtask/src/db.rs",
        "xtask/src/license_keys.rs",
        "xtask/src/main.rs",
        "xtask/src/ttfb_probe.rs",
        "tests/test_suite/bin/bench_hot_account.rs",
    ];
    for (file, call, _) in ENV_ALLOWLIST {
        assert!(!settings_readers.contains(&file), "{file}");
        assert!(!call.contains("LITELLM_"), "{file}: {call}");
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains(call), "stale allowlist entry {file}: {call}");
    }
}

#[test]
fn skipped_tsv_literal_outside_the_gate_module_is_rejected_but_prose_is_not() {
    let root = fixture(
        "strict_scan_skip_file",
        &[
            (
                "tests/test_suite/suite/a.rs",
                format!(
                    "/// recorded in `{SKIP_FILE}`\nfn f() {{ let _ = dir.join(\"{SKIP_FILE}\"); }}\n"
                ),
            ),
            (
                "tests/test_suite/src/live.rs",
                format!("fn g() {{ let _ = dir.join(\"{SKIP_FILE}\"); }}\n"),
            ),
        ],
    );
    assert_eq!(
        rules(&root),
        [(
            "tests/test_suite/suite/a.rs".to_owned(),
            2,
            ScanRule::DirectSkipFileWrite
        )]
    );
}

#[test]
fn a_gated_test_without_a_gate_call_is_rejected() {
    let body = "#[tokio::test]\nasync fn fetch_live() {\n    if missing() {\n        return;\n    }\n}\n\n#[test]\nfn gated_live() {\n    let _ = live::require(\"x\", &[]);\n}\n\n#[test]\nfn local_only() {}\n\nmod live {\n    #[test]\n    fn inside_the_module() {\n        let value = { 1 };\n        let _ = value;\n    }\n}\n";
    let root = fixture(
        "strict_scan_gate",
        &[("tests/test_suite/suite/a.rs", body.to_owned())],
    );
    assert_eq!(
        rules(&root),
        [
            (
                "tests/test_suite/suite/a.rs".to_owned(),
                2,
                ScanRule::LiveTestWithoutGate
            ),
            (
                "tests/test_suite/suite/a.rs".to_owned(),
                18,
                ScanRule::LiveTestWithoutGate
            ),
        ]
    );
}

#[test]
fn only_the_live_suffix_and_the_live_module_need_a_gate_and_helpers_named_live_count() {
    let body = "#[test]\nfn team_liveness_is_rechecked() {}\n\n#[test]\nfn chat_live() {\n    live_chat(\"x\");\n}\n\n#[test]\nfn vertex_live_route_maps_to_the_adapter() {}\n";
    let root = fixture(
        "strict_scan_suffix",
        &[("tests/test_suite/suite/a.rs", body.to_owned())],
    );
    assert!(rules(&root).is_empty());
}

#[test]
fn braces_inside_strings_and_comments_do_not_end_a_function_body() {
    let body = "#[test]\nfn text_live() {\n    let s = \"}\";\n    // }\n    let c = '}';\n    live::require(\"x\", &[]).unwrap();\n}\n";
    let root = fixture(
        "strict_scan_braces",
        &[("tests/test_suite/suite/a.rs", body.to_owned())],
    );
    assert!(rules(&root).is_empty());
}

#[test]
fn star_projections_in_sqlx_macro_text_are_rejected_and_other_stars_are_not() {
    let crate_body = format!(
        r##"fn a() {{
    {QUERY}r#"WITH g AS (SELECT 1 AS n)
       SELECT * FROM g"#);
    {QUERY_AS}Row, "SELECT DISTINCT t.* FROM t");
    {QUERY_SCALAR}"DELETE FROM t RETURNING *");
    {QUERY}"SELECT count(*), sum(a * b), f(t.*) FROM t WHERE x = '*' -- , *");
    {QUERY}"SELECT a, * FROM t");
    let prose = "SELECT * FROM t";
}}
"##
    );
    let root = fixture(
        "strict_scan_select_star",
        &[
            ("crates/x/src/a.rs", crate_body),
            (
                "tests/test_suite/suite/a.rs",
                format!("fn t() {{ {QUERY}\"SELECT * FROM t\"); }}\n"),
            ),
        ],
    );
    let star = |rel: &str, line| (rel.to_owned(), line, ScanRule::SelectStar);
    assert_eq!(
        rules(&root),
        [
            star("tests/test_suite/suite/a.rs", 1),
            star("crates/x/src/a.rs", 3),
            star("crates/x/src/a.rs", 4),
            star("crates/x/src/a.rs", 5),
            star("crates/x/src/a.rs", 7),
        ]
    );
}

#[test]
fn crates_are_not_scanned_for_the_test_only_rules() {
    let root = fixture(
        "strict_scan_select_star_only",
        &[(
            "crates/x/src/a.rs",
            format!("{IGNORE}]\nfn f() {{ let _ = {ENV_VAR}; }}\n"),
        )],
    );
    assert_eq!(
        rules(&root),
        [("crates/x/src/a.rs".to_owned(), 2, ScanRule::DirectEnvRead)]
    );
}

#[test]
fn whole_environment_reads_are_rejected_outside_the_allowlist() {
    let root = fixture(
        "strict_scan_env_vars",
        &[(
            "tests/test_suite/suite/a.rs",
            format!("fn f() {{\n    let _ = {ENV_VARS};\n    let _ = {ENV_VARS_OS};\n}}\n"),
        )],
    );
    let read = |line| {
        (
            "tests/test_suite/suite/a.rs".to_owned(),
            line,
            ScanRule::DirectEnvRead,
        )
    };
    assert_eq!(rules(&root), [read(2), read(3)]);
}

#[test]
fn a_listed_crate_file_may_read_the_env_up_to_its_count_and_one_more_read_rejects_every_read() {
    let (listed, reads, _) = CRATE_ENV_READS[0];
    let call = CRATE_ENV_READ_CALLS
        .iter()
        .find(|(file, _)| *file == listed)
        .map(|(_, call)| *call)
        .unwrap();
    let body = |count: usize| {
        (0..count)
            .map(|index| format!("fn f{index}() {{ let _ = std::{call}; }}\n"))
            .collect::<String>()
    };
    let root = fixture("strict_scan_crate_env_listed", &[(listed, body(reads))]);
    assert!(rules(&root).is_empty());

    let root = fixture("strict_scan_crate_env_extra", &[(listed, body(reads + 1))]);
    let flagged = rules(&root);
    assert_eq!(flagged.len(), reads + 1, "{flagged:?}");
    assert!(
        flagged
            .iter()
            .all(|(rel, _, rule)| rel == listed && *rule == ScanRule::DirectEnvRead),
        "{flagged:?}"
    );
}

/// Audit F11: within its count a listed file may read only the variables its
/// `CRATE_ENV_READ_CALLS` entries name.
#[test]
fn a_listed_crate_file_reading_another_variable_within_its_count_is_rejected() {
    let (listed, reads, _) = CRATE_ENV_READS[0];
    assert_eq!(reads, 1);
    let root = fixture(
        "strict_scan_crate_env_identity",
        &[(listed, format!("fn f() {{ let _ = {ENV_VAR_OS}; }}\n"))],
    );
    assert_eq!(
        rules(&root),
        [(listed.to_owned(), 1, ScanRule::DirectEnvRead)]
    );
}

#[test]
fn every_crate_env_read_call_belongs_to_a_listed_file_and_every_listed_file_has_its_calls() {
    for (file, call) in CRATE_ENV_READ_CALLS {
        assert!(
            CRATE_ENV_READS.iter().any(|(listed, _, _)| *listed == file),
            "{file}: {call}"
        );
    }
    for (file, reads, _) in CRATE_ENV_READS {
        let calls = CRATE_ENV_READ_CALLS
            .iter()
            .filter(|(listed, _)| *listed == file)
            .count();
        assert_eq!(calls, reads, "{file}");
    }
}

#[test]
fn every_crate_env_read_entry_is_under_crates_with_a_count_and_a_reason() {
    assert!(CRATE_ENV_READS.iter().all(|(path, reads, reason)| {
        path.starts_with("crates/") && *reads > 0 && !reason.trim().is_empty()
    }));
}

#[test]
fn a_refusal_reason_literal_in_crates_outside_the_allowlist_is_rejected() {
    let crate_body = concat!(
        "// a \"price_missing\" refusal\n",
        "fn a() -> Unboundable { Unboundable { unit: \"cost\", reason: \"price_missing\" } }\n",
        "fn b() { fail(\"cost\", \"price_required\"); }\n",
        "fn c() { fail(\"window\", \"bound_required\"); }\n",
        "const RESERVED: &str = \"price_missing_reserved\";\n",
        "fn d() { fail(\"cost\", PRICE_MISSING); }\n",
    );
    let (allowed, _) = REFUSAL_REASON_ALLOWLIST[0];
    let root = fixture(
        "strict_scan_refusal_reason",
        &[
            ("crates/x/src/a.rs", crate_body.to_owned()),
            (
                allowed,
                "pub const PRICE_MISSING: &str = \"price_missing\";\n".to_owned(),
            ),
            (
                "tests/test_suite/suite/a.rs",
                "fn t() { assert_eq!(reason, \"price_missing\"); }\n".to_owned(),
            ),
        ],
    );
    let retyped = |line| {
        (
            "crates/x/src/a.rs".to_owned(),
            line,
            ScanRule::RetypedRefusalReason,
        )
    };
    assert_eq!(rules(&root), [retyped(2), retyped(3), retyped(4)]);
}

#[test]
fn every_refusal_reason_allowlist_entry_names_a_reason() {
    assert!(
        REFUSAL_REASON_ALLOWLIST
            .iter()
            .all(|(path, reason)| path.starts_with("crates/") && !reason.trim().is_empty())
    );
}

#[test]
fn a_clamp_of_a_client_limit_in_crates_outside_the_allowlist_is_rejected() {
    let (listed, text, _) = CLAMP_ALLOWLIST[0];
    let crate_body = concat!(
        "fn a() { let n = body.max_tokens.min(cap); }\n",
        "// asked.min(cap) in a comment\n",
        "fn b() { let t = deadline.min(other); }\n",
        "fn c() { let k = asked.clamp(1, 10); }\n",
        "fn d() { let s = input.timeout_secs.unwrap_or(9); }\n",
    );
    let root = fixture(
        "strict_scan_clamp",
        &[
            ("crates/x/src/a.rs", crate_body.to_owned()),
            (
                listed,
                format!("fn e() {{ let x = {text}; }}\nfn f() {{ let y = asked.min(cap); }}\n"),
            ),
            (
                "tests/test_suite/suite/a.rs",
                "fn t() { let n = body.max_tokens.min(cap); }\n".to_owned(),
            ),
        ],
    );
    let clamped = |rel: &str, line| (rel.to_owned(), line, ScanRule::ClampedClientValue);
    assert!(
        listed < "crates/x/src/a.rs",
        "files are scanned in path order"
    );
    assert_eq!(
        rules(&root),
        [
            clamped(listed, 2),
            clamped("crates/x/src/a.rs", 1),
            clamped("crates/x/src/a.rs", 4),
        ]
    );
}

#[test]
fn an_unused_actor_in_an_admin_flows_impl_is_rejected_and_elsewhere_is_not() {
    let crate_body = concat!(
        "impl<R> FooFlows for Foo<R> {\n",
        "    fn a(&self, _actor: &Actor) -> u8 { 0 }\n",
        "    fn b(&self, actor: &Actor) -> u8 { check(actor) }\n",
        "}\n",
        "impl Assist for Plain {\n",
        "    fn c(&self, _actor: &Actor) -> u8 { 0 }\n",
        "}\n",
        "flows! {\n",
        "    BarFlows for Bar<R>,\n",
        "    impl [R: Repo] where [] {\n",
        "        fn d(&self, _actor: &Actor) -> u8;\n",
        "    }\n",
        "}\n",
    );
    let root = fixture(
        "strict_scan_unused_actor",
        &[("crates/x/src/a.rs", crate_body.to_owned())],
    );
    let unused = |line| {
        (
            "crates/x/src/a.rs".to_owned(),
            line,
            ScanRule::UnusedActorInFlows,
        )
    };
    assert_eq!(rules(&root), [unused(2), unused(11)]);
}

#[test]
fn a_new_copy_of_the_actor_scope_helpers_is_rejected_outside_the_allowlist() {
    let (listed, _) = ACTOR_SCOPE_HELPER_ALLOWLIST[0];
    let helpers = concat!(
        "fn actor_orgs(actor: &Actor) -> Vec<OrgId> { Vec::new() }\n",
        "// fn actor_orgs(actor: &Actor) in prose\n",
        "pub(crate) fn actor_teams(actor: &Actor) -> Vec<TeamId> { Vec::new() }\n",
        "fn f() { let _ = actor_orgs(actor); }\n",
    );
    let root = fixture(
        "strict_scan_actor_helpers",
        &[
            ("crates/x/src/a.rs", helpers.to_owned()),
            (listed, helpers.to_owned()),
        ],
    );
    let copy = |line| {
        (
            "crates/x/src/a.rs".to_owned(),
            line,
            ScanRule::ActorScopeHelperCopy,
        )
    };
    assert_eq!(rules(&root), [copy(1), copy(3)]);
}

#[test]
fn an_admin_resource_without_a_matrix_row_is_rejected() {
    let source = concat!(
        "#[derive(Debug)]\npub enum AdminResource {\n    /// The teams, with a { brace.\n",
        "    Teams,\n    Keys,\n}\n\npub enum Action {\n    Read,\n}\n",
    )
    .to_owned();
    let matrix = "rows = [\n  [\"org_admin\", \"own_org\", \"Teams\", \"write\", \"allow\"],\n]\n";
    let root = fixture(
        "strict_scan_matrix_rows",
        &[
            ("crates/domain/src/authz.rs", source),
            (
                "tests/test_suite/fixtures/admin/authz_matrix.toml",
                matrix.to_owned(),
            ),
        ],
    );
    assert_eq!(
        rules(&root),
        [(
            "crates/domain/src/authz.rs".to_owned(),
            5,
            ScanRule::AdminResourceWithoutMatrixRow
        )]
    );
}

#[test]
fn every_new_allowlist_entry_is_under_crates_and_names_a_reason() {
    for (path, text, reason) in CLAMP_ALLOWLIST {
        assert!(path.starts_with("crates/") && !text.is_empty() && !reason.trim().is_empty());
    }
    assert!(
        ACTOR_SCOPE_HELPER_ALLOWLIST
            .iter()
            .all(|(path, reason)| path.starts_with("crates/") && !reason.trim().is_empty())
    );
}

/// A fixture test file; `ASSERT(` stands for the plain assert macro so this file's own tests
/// hold no bare-predicate assertion.
fn with_asserts(text: &str) -> String {
    text.replace("ASSERT(", concat!("assert", "!("))
}

#[test]
fn a_test_whose_only_assertion_is_a_bare_is_err_is_rejected_and_a_pinned_one_is_not() {
    let body = with_asserts(concat!(
        "#[test]\nfn only_is_err() {\n    ASSERT(parse(\")\").is_err());\n}\n\n",
        "#[test]\nfn pinned_with_matches() {\n    ASSERT(parse(\"x\").is_err());\n",
        "    ASSERT(matches!(parse(\"x\"), Err(E::Bad)));\n}\n\n",
        "#[tokio::test]\nasync fn pinned_with_unwrap_err() {\n",
        "    let err = parse(\"x\").unwrap_err();\n    assert_eq!(err, E::Bad);\n}\n\n",
        "#[test]\nfn only_is_ok() {\n    ASSERT(parse(\"1\").is_ok());\n}\n\n",
        "#[test]\nfn two_bare_predicates() {\n",
        "    ASSERT(parse(\"x\").is_err() && cache.get(\"x\").is_none());\n}\n\n",
        "#[test]\n#[should_panic(expected = \"bad\")]\nfn should_panic_counts() {\n",
        "    ASSERT(parse(\"x\").is_err());\n    parse(\"x\").unwrap();\n}\n\n",
        "#[test]\nfn a_plain_assert_pins() {\n    ASSERT(parse(\"x\").is_err());\n",
        "    ASSERT(calls() == 0);\n}\n\n",
        "#[test]\nfn debug_assert_does_not_pin() {\n    debug_ASSERT(ready());\n",
        "    ASSERT(parse(\"x\").is_err());\n}\n\n",
        "fn helper_is_not_a_test() {\n    ASSERT(parse(\"x\").is_err());\n}\n",
    ));
    let root = fixture(
        "strict_scan_is_err_only",
        &[("tests/test_suite/suite/a.rs", body)],
    );
    let bare = |line| {
        (
            "tests/test_suite/suite/a.rs".to_owned(),
            line,
            ScanRule::IsErrOnlyAssertion,
        )
    };
    assert_eq!(rules(&root), [bare(2), bare(24), bare(42)]);
}

/// Audit F2: in the refusal test directories each bare `.is_err()` assertion is a violation of its
/// own, even when the test pins another value.
#[test]
fn a_bare_is_err_assertion_in_a_refusal_test_directory_is_a_violation_on_its_own() {
    let body = concat!(
        "#[test]\nfn pins_one_refusal_and_not_the_other() {\n",
        "    assert_eq!(refuse(\"a\").unwrap_err(), E::Forbidden);\n",
        "    assert!(refuse(\"b\").is_err());\n",
        "    assert!(matches!(refuse(\"c\"), Err(E::Bad)));\n",
        "    assert!(refuse(\"d\").is_err());\n}\n\n",
        "#[test]\n#[should_panic(expected = \"bad\")]\nfn should_panic_counts() {\n",
        "    assert!(refuse(\"x\").is_err());\n    refuse(\"x\").unwrap();\n}\n",
    );
    let rel = "tests/test_suite/suite/app/admin/a.rs";
    let root = fixture(
        "strict_scan_is_err_per_assertion",
        &[(rel, body.to_owned())],
    );
    let bare = |line| (rel.to_owned(), line, ScanRule::IsErrOnlyAssertion);
    assert_eq!(rules(&root), [bare(4), bare(6)]);
    let elsewhere = fixture(
        "strict_scan_is_err_per_test",
        &[("tests/test_suite/suite/a.rs", body.to_owned())],
    );
    assert!(rules(&elsewhere).is_empty(), "{:?}", rules(&elsewhere));
}

#[test]
fn every_is_err_only_allowlist_entry_names_a_test_file_a_test_and_a_reason() {
    for (path, test, reason) in IS_ERR_ONLY_ALLOWLIST {
        assert!(path.starts_with("tests/test_suite/"), "{path}");
        assert!(
            !test.is_empty() && !reason.trim().is_empty(),
            "{path} {test}"
        );
    }
}

/// A registry with a wrapped constant, a code only a comment names (stale) and a code a test
/// names through the registry path.
const REGISTRY: &str = concat!(
    "pub const ALPHA: &str = \"alpha\";\n",
    "pub const BETA_LONG: &str =\n    \"beta_long\";\n",
    "pub const GAMMA: &str = \"gamma\";\n",
    "pub const ZETA: &str = \"zeta\";\n",
);

#[test]
fn registry_codes_are_registered_produced_and_tested() {
    let producer = concat!(
        "fn f() { reply((StatusCode::NOT_FOUND, \"alpha\")); }\n",
        "fn g() {\n    reply(StatusCode::CONFLICT,\n        \"delta\");\n}\n",
        "const B: &str = \"beta_long\";\nconst Z: &str = \"zeta\";\n",
        "// \"gamma\" is only named in a comment\n",
    );
    let reserved = concat!(
        "pub const RESERVED_CODES: &[&str] = &[\n",
        "    \"alpha\",\n    \"epsilon\",\n];\n",
    );
    let test = concat!(
        "#[test]\nfn t() {\n    assert_eq!(code, \"alpha\");\n",
        "    assert_eq!(code, refusal_codes::ZETA);\n}\n// \"beta_long\" in prose\n",
    );
    let root = fixture(
        "strict_scan_refusal_registry",
        &[
            (REGISTRY_FILE, REGISTRY.to_owned()),
            (RESERVED_CODES_FILE, reserved.to_owned()),
            ("crates/x/src/a.rs", producer.to_owned()),
            ("tests/test_suite/suite/a.rs", test.to_owned()),
        ],
    );
    let at = |rel: &str, line, rule| (rel.to_owned(), line, rule);
    assert!(RESERVED_CODES_FILE < "crates/x/src/a.rs" && REGISTRY_FILE < "crates/x/src/a.rs");
    assert_eq!(
        rules(&root),
        [
            at(RESERVED_CODES_FILE, 3, ScanRule::UnregisteredRefusalCode),
            at("crates/x/src/a.rs", 4, ScanRule::UnregisteredRefusalCode),
            at(REGISTRY_FILE, 2, ScanRule::UntestedRefusalCode),
            at(REGISTRY_FILE, 4, ScanRule::StaleRefusalCode),
        ]
    );
}

#[test]
fn the_cost_bound_reasons_are_registry_codes_that_need_a_test() {
    let registry = concat!(
        "pub use litellm_domain::cost::bound::{PRICE_MISSING};\n",
        "pub const ALPHA: &str = \"alpha\";\n",
    );
    let bound = "/// The reason.\npub const PRICE_MISSING: &str = \"price_missing\";\n";
    let files = |test: &str| {
        [
            (REGISTRY_FILE, registry.to_owned()),
            (COST_BOUND_FILE, bound.to_owned()),
            (
                "crates/x/src/a.rs",
                "const A: &str = \"alpha\";\n".to_owned(),
            ),
            ("tests/test_suite/suite/a.rs", test.to_owned()),
        ]
    };
    let root = fixture(
        "strict_scan_refusal_registry_bound",
        &files("#[test]\nfn t() { assert_eq!(a, \"alpha\"); assert_eq!(b, \"price_missing\"); }\n"),
    );
    assert!(rules(&root).is_empty(), "{:?}", rules(&root));

    let root = fixture(
        "strict_scan_refusal_registry_bound_untested",
        &files("#[test]\nfn t() { assert_eq!(a, \"alpha\"); }\n"),
    );
    assert_eq!(
        rules(&root),
        [(COST_BOUND_FILE.to_owned(), 2, ScanRule::UntestedRefusalCode)]
    );
}

/// Audit F1: the codes a `fn code() -> &'static str` returns are registry codes (outside
/// `CODE_FN_NOT_WIRE`), and a code counts as tested only in a test that asserts or in a helper of
/// the same file such a test reaches.
#[test]
fn fn_code_strings_are_registered_and_tested_only_where_an_asserting_test_reaches() {
    let registry = concat!(
        "pub const ALPHA: &str = \"alpha\";\n",
        "pub const GAMMA: &str = \"gamma\";\n",
        "pub const ZETA: &str = \"zeta\";\n",
    );
    let producer = concat!(
        "impl Error {\n",
        "    pub fn code(&self) -> &'static str {\n",
        "        match self {\n",
        "            Error::A => \"alpha\",\n",
        "            Error::B => \"theta\",\n",
        "        }\n",
        "    }\n",
        "    pub fn status(&self) -> u16 {\n        404\n    }\n",
        "}\n",
        "const G: &str = \"gamma\";\nconst Z: &str = \"zeta\";\n",
    );
    let not_wire = "impl TestResult {\n    pub fn code(self) -> &'static str {\n        \"delivered\"\n    }\n}\n";
    let test = concat!(
        "fn rows() -> Vec<&'static str> {\n    vec![\"alpha\"]\n}\n\n",
        "fn uncalled() -> &'static str {\n    \"zeta\"\n}\n\n",
        "#[test]\nfn table() {\n    for code in rows() {\n        assert_eq!(code.len(), 5);\n    }\n}\n\n",
        "#[test]\nfn asserts_nothing() {\n    drop(\"gamma\");\n}\n",
    );
    let root = fixture(
        "strict_scan_refusal_registry_code_fn",
        &[
            (REGISTRY_FILE, registry.to_owned()),
            ("crates/app/src/alerting/admin.rs", not_wire.to_owned()),
            ("crates/x/src/a.rs", producer.to_owned()),
            ("tests/test_suite/suite/a.rs", test.to_owned()),
            (
                "tests/test_suite/src/support.rs",
                "fn f() { assert_eq!(\"gamma\", G); }\n".to_owned(),
            ),
        ],
    );
    let at = |rel: &str, line, rule| (rel.to_owned(), line, rule);
    assert_eq!(
        rules(&root),
        [
            at("crates/x/src/a.rs", 5, ScanRule::UnregisteredRefusalCode),
            at(REGISTRY_FILE, 2, ScanRule::UntestedRefusalCode),
            at(REGISTRY_FILE, 3, ScanRule::UntestedRefusalCode),
        ]
    );
    assert!(CODE_FN_NOT_WIRE.iter().any(|(file, ty, reason)| {
        *file == "crates/app/src/alerting/admin.rs" && *ty == "TestResult" && !reason.is_empty()
    }));
}

const DEBTS: &str = concat!(
    "[[debt]]\ntest = \"a::gated::fetch_live\"\n\n",
    "[[debt]]\ntest = \"a::gated::derived_id\"\n\n",
    "[[debt]]\ntest = \"a::other_test\"\n",
);

#[test]
fn a_skip_id_without_a_debt_or_naming_another_test_is_rejected() {
    let body = concat!(
        "mod gated {\n",
        "    #[test]\n    fn fetch_live() {\n",
        "        let _ = live::require(\"a::gated::fetch_live\", &[\"K\"]);\n    }\n\n",
        "    #[tokio::test]\n    async fn derived_id() {\n",
        "        let test = litellm_test_suite::test_id!();\n",
        "        let _ = live::evaluate(live::mode().unwrap(), &test, &[], log);\n    }\n\n",
        "    #[test]\n    fn no_debt_row() {\n",
        "        let _ = require_live(&litellm_test_suite::test_id!(), &[], false);\n    }\n",
        "}\n\n",
        "#[test]\nfn borrows_another_id() {\n",
        "    let _ = live::require(\"a::other_test\", &[]);\n}\n\n",
        "#[test]\nfn computed_id() {\n    let _ = cells_recorded(&name(), &[]);\n}\n\n",
        "#[test]\nfn constant_id() {\n    const TEST: &str = \"a::constant_id\";\n",
        "    let _ = ensure_installed(TEST);\n}\n\n",
        "#[test]\nfn opportunistic_and_methods_are_not_skips() {\n",
        "    live::skip_opportunistic(\"x\", log).unwrap();\n    let _ = rig.recorded();\n}\n",
    );
    let root = fixture(
        "strict_scan_skip_debt",
        &[
            ("tests/test_suite/suite/a.rs", body.to_owned()),
            ("docs/parity/live_debts.toml", DEBTS.to_owned()),
        ],
    );
    let skip = |line| {
        (
            "tests/test_suite/suite/a.rs".to_owned(),
            line,
            ScanRule::SkipWithoutDebt,
        )
    };
    assert_eq!(rules(&root), [skip(15), skip(21), skip(26), skip(32)]);
}

/// A test whose `#[test]` is followed by an attribute spread over several lines is still a test:
/// its derived id is checked against the debts, not taken for a helper's.
#[test]
fn a_test_with_a_multi_line_attribute_after_its_test_attribute_is_checked_as_a_test() {
    let body = concat!(
        "#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = \"x\"
)]
",
        "async fn other_test() {
",
        "    let name = litellm_test_suite::test_id!();
",
        "    let _ = live::evaluate(mode, &name, &[], log);
}
",
    );
    let root = fixture(
        "strict_scan_skip_debt_spread_attribute",
        &[
            ("tests/test_suite/suite/a.rs", body.to_owned()),
            ("docs/parity/live_debts.toml", DEBTS.to_owned()),
        ],
    );
    let found = rules(&root);
    assert!(found.is_empty(), "{found:?}");
}

/// Audit F12: a skip call in a helper takes its id from a parameter (checked at each test's call)
/// or from a literal with a debt row.
#[test]
fn a_skip_call_in_a_helper_is_checked_where_the_helper_and_its_callers_name_the_id() {
    let body = concat!(
        "fn helper_forwards(test: &str) {\n",
        "    let _ = live::require(test, &[\"K\"]);\n}\n\n",
        "fn helper_literal() {\n",
        "    let _ = live::require(\"a::other_test\", &[\"K\"]);\n}\n\n",
        "fn helper_unknown() {\n",
        "    let _ = live::require(\"a::no_row\", &[\"K\"]);\n}\n\n",
        "#[test]\nfn other_test() {\n    helper_forwards(\"a::other_test\");\n}\n\n",
        "#[test]\nfn calls_with_another_id() {\n    helper_forwards(\"a::other_test\");\n}\n",
    );
    let root = fixture(
        "strict_scan_skip_debt_helpers",
        &[
            ("tests/test_suite/suite/a.rs", body.to_owned()),
            ("docs/parity/live_debts.toml", DEBTS.to_owned()),
        ],
    );
    let skip = |line| {
        (
            "tests/test_suite/suite/a.rs".to_owned(),
            line,
            ScanRule::SkipWithoutDebt,
        )
    };
    assert_eq!(rules(&root), [skip(10), skip(20)]);
}

#[test]
fn every_skip_id_allowlist_entry_names_a_suite_test_and_a_reason() {
    for (path, test, reason) in SKIP_ID_ALLOWLIST {
        assert!(path.starts_with("tests/test_suite/suite/"), "{path}");
        assert!(
            !test.is_empty() && !reason.trim().is_empty(),
            "{path} {test}"
        );
    }
}

#[test]
fn a_bare_sleep_is_rejected_and_poll_loops_markers_and_helpers_are_not() {
    let body = concat!(
        "#[tokio::test]\nasync fn bare() {\n",
        "    tokio::time::sleep(Duration::from_millis(50)).await;\n}\n\n",
        "#[tokio::test]\nasync fn polled() {\n    let deadline = Instant::now() + LIMIT;\n",
        "    loop {\n        if ready() { break; }\n",
        "        tokio::time::sleep(STEP).await;\n    }\n",
        "    while !ready() {\n        tokio::time::sleep(STEP).await;\n    }\n}\n\n",
        "#[test]\nfn marked() {\n",
        "    std::thread::sleep(Duration::from_millis(2)); // scenario sleep: distinct ULIDs\n",
        "    std::thread::sleep(Duration::from_millis(2)); // scenario sleep:\n}\n\n",
        "#[test]\nfn a_plain_for_loop_is_no_poll() {\n",
        "    for _ in 0..3 {\n        std::thread::sleep(STEP);\n    }\n}\n\n",
        "async fn helper() {\n    tokio::time::sleep(STEP).await;\n}\n",
    );
    let root = fixture(
        "strict_scan_bare_sleep",
        &[("tests/test_suite/suite/a.rs", body.to_owned())],
    );
    let bare = |line| {
        (
            "tests/test_suite/suite/a.rs".to_owned(),
            line,
            ScanRule::BareSleep,
        )
    };
    assert!(SCENARIO_SLEEP_MARKER.starts_with("//"));
    assert_eq!(rules(&root), [bare(3), bare(21), bare(27)]);
}

#[test]
fn every_untested_allowlist_entry_names_a_code_and_a_reason() {
    for (code, reason) in UNTESTED_ALLOWLIST {
        assert!(!code.is_empty() && !reason.trim().is_empty(), "{code}");
    }
}

#[test]
fn the_real_repository_has_zero_violations() {
    let violations = scan(&workspace_root()).unwrap();
    assert!(violations.is_empty(), "{violations:#?}");
}
