//! The static schema lint (ruling 144): index support for queries on large tables, enum CHECKs
//! mirroring the domain, money columns that refuse negative values.

use std::path::{Path, PathBuf};

use ::xtask::schema_lint::{
    EnumColumn, Exemption, Expect, Finding, LintConfig, SchemaRule, UNMAPPED_ENUM_COLUMNS, lint,
    lint_sources, workspace_config,
};
use litellm_domain::billing::ChargePolicy;
use litellm_domain::resource::ResourceKind;
use litellm_test_suite::workspace_root;

const QUERY: &str = concat!("sqlx::query", "!(");
const QUERY_AS: &str = concat!("sqlx::query_as", "!(");

const SCHEMA: &str = "
CREATE TABLE big (
  id uuid PRIMARY KEY, org_id uuid NOT NULL, team_id uuid,
  state text NOT NULL CHECK (state IN ('open','closed')), flagged boolean NOT NULL DEFAULT false,
  scope_id text NOT NULL, at timestamptz NOT NULL, note text
);
CREATE INDEX big_state_at ON big (state, at);
CREATE INDEX big_at ON big (at);
CREATE INDEX big_team_at ON big (team_id, at DESC) WHERE team_id IS NOT NULL;
CREATE INDEX big_open_at ON big (at) WHERE state IN ('open');
CREATE INDEX big_scope_org ON big (split_part(scope_id, ':', 1), at);
CREATE TABLE small (id uuid PRIMARY KEY, org_id uuid NOT NULL);
";

fn config() -> LintConfig {
    LintConfig {
        large_tables: vec!["big"],
        exemptions: Vec::new(),
        enum_columns: Vec::new(),
        unmapped_enums: vec![("big", "state", "fixture column of the index rules")],
        signed_money: Vec::new(),
    }
}

/// The findings for one source file holding `sql` in a `query!` at line 2.
fn findings_for(schema: &str, sql: &str, config: &LintConfig) -> Vec<Finding> {
    let source = format!("fn f() {{\n    {QUERY}r#\"{sql}\"#);\n}}\n");
    lint_sources(
        Path::new("scripts/schema.sql"),
        schema,
        &[("crates/x/src/a.rs".to_owned(), source)],
        config,
    )
}

fn unindexed(schema: &str, sql: &str) -> Vec<(PathBuf, usize)> {
    findings_for(schema, sql, &config())
        .into_iter()
        .filter(|f| matches!(&f.rule, SchemaRule::UnindexedQuery { table } if table == "big"))
        .map(|f| (f.path, f.line))
        .collect()
}

#[test]
fn workspace_schema_and_queries_have_no_lint_findings() {
    let findings = lint(&workspace_root()).unwrap();
    assert!(findings.is_empty(), "{findings:#?}");
}

#[test]
fn query_on_a_large_table_with_no_matching_index_is_reported_at_its_line() {
    assert_eq!(
        unindexed(SCHEMA, "SELECT id FROM big WHERE org_id = $1"),
        [(PathBuf::from("crates/x/src/a.rs"), 2)]
    );
}

#[test]
fn query_on_a_small_table_is_not_checked() {
    assert!(unindexed(SCHEMA, "SELECT id FROM small WHERE org_id = $1").is_empty());
}

#[test]
fn primary_key_and_leading_index_column_serve_the_query() {
    for sql in [
        "SELECT org_id FROM big WHERE id = $1",
        "SELECT org_id FROM big b WHERE b.id = ANY($1) FOR UPDATE",
        "UPDATE big SET note = $2 WHERE id = $1",
        "SELECT s.id FROM small s JOIN big b ON b.id = s.id",
        "SELECT id FROM big WHERE split_part(scope_id, ':', 1) = $1 AND at >= $2",
    ] {
        assert!(unindexed(SCHEMA, sql).is_empty(), "{sql}");
    }
}

#[test]
fn a_prefix_of_only_enum_columns_does_not_serve_the_query() {
    assert_eq!(
        unindexed(
            SCHEMA,
            "SELECT id FROM big WHERE state = 'closed' AND note = $1"
        )
        .len(),
        1,
        "state is low cardinality and at is not constrained"
    );
    assert!(
        unindexed(
            SCHEMA,
            "SELECT id FROM big WHERE state = 'closed' AND at < $1"
        )
        .is_empty(),
        "state then at is a selective prefix"
    );
}

#[test]
fn an_optional_filter_does_not_count_as_a_predicate() {
    assert_eq!(
        unindexed(
            SCHEMA,
            "SELECT id FROM big WHERE ($1::uuid IS NULL OR id = $1) AND note = $2"
        )
        .len(),
        1
    );
    assert_eq!(
        unindexed(SCHEMA, "SELECT id FROM big WHERE $1 OR id = ANY($2)").len(),
        1
    );
}

#[test]
fn a_partial_index_serves_only_when_the_query_implies_its_predicate() {
    for sql in [
        "SELECT id FROM big WHERE state = 'open' AND note = $1",
        "SELECT id FROM big WHERE team_id = $1",
        "SELECT min(at) FROM big WHERE state IN ('open')",
    ] {
        assert!(unindexed(SCHEMA, sql).is_empty(), "{sql}");
    }
    assert_eq!(
        unindexed(
            SCHEMA,
            "SELECT id FROM big WHERE state <> 'open' AND note = $1"
        )
        .len(),
        1,
        "a closed row is outside big_open_at"
    );
}

#[test]
fn an_unfiltered_read_is_served_only_by_an_index_led_by_its_top_n_or_extreme_column() {
    assert!(unindexed(SCHEMA, "SELECT max(at) FROM big").is_empty());
    assert!(unindexed(SCHEMA, "SELECT id FROM big ORDER BY id LIMIT 10").is_empty());
    assert_eq!(unindexed(SCHEMA, "SELECT count(id) FROM big").len(), 1);
    assert_eq!(
        unindexed(SCHEMA, "SELECT id FROM big ORDER BY note LIMIT 10").len(),
        1
    );
}

#[test]
fn a_row_value_comparison_counts_each_column() {
    let schema = "CREATE TABLE big (id uuid PRIMARY KEY, request_id uuid NOT NULL, slot integer NOT NULL, \
                  UNIQUE (request_id, slot));";
    assert!(
        unindexed(
            schema,
            "SELECT w.k FROM w LEFT JOIN big b ON (b.request_id, b.slot) = (w.r, w.s)"
        )
        .is_empty()
    );
}

#[test]
fn a_subquery_reference_is_checked_on_its_own_predicates() {
    assert_eq!(
        unindexed(
            SCHEMA,
            "SELECT s.id FROM small s WHERE s.id = $1 AND EXISTS (SELECT 1 FROM big b WHERE b.note = s.id)"
        )
        .len(),
        1
    );
}

#[test]
fn a_typed_query_macro_is_read_after_its_type_argument() {
    let source = format!(
        "fn f() {{\n    {QUERY_AS}\n        Row,\n        \"SELECT id FROM big WHERE note = $1\"\n    );\n}}\n"
    );
    let findings = lint_sources(
        Path::new("scripts/schema.sql"),
        SCHEMA,
        &[("crates/x/src/a.rs".to_owned(), source)],
        &config(),
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].line, 4);
}

#[test]
fn an_exemption_silences_its_query_and_an_unused_one_is_reported() {
    let mut cfg = config();
    cfg.exemptions = vec![Exemption {
        path: "crates/x/src/a.rs",
        table: "big",
        needle: "org_id = $1",
        reason: "test",
    }];
    assert!(findings_for(SCHEMA, "SELECT id FROM big WHERE org_id = $1", &cfg).is_empty());
    assert_eq!(
        findings_for(SCHEMA, "SELECT id FROM big WHERE id = $1", &cfg)
            .into_iter()
            .map(|f| f.rule)
            .collect::<Vec<_>>(),
        [SchemaRule::StaleExemption {
            table: "big".to_owned(),
            needle: "org_id = $1".to_owned()
        }]
    );
}

fn enum_config(expect: Expect) -> LintConfig {
    LintConfig {
        large_tables: Vec::new(),
        exemptions: Vec::new(),
        enum_columns: vec![EnumColumn {
            table: "t",
            column: "kind",
            expect,
        }],
        unmapped_enums: Vec::new(),
        signed_money: Vec::new(),
    }
}

fn schema_rules(schema: &str, config: &LintConfig) -> Vec<SchemaRule> {
    lint_sources(Path::new("scripts/schema.sql"), schema, &[], config)
        .into_iter()
        .map(|f| f.rule)
        .collect()
}

#[test]
fn enum_column_with_the_domain_list_passes() {
    let schema =
        "CREATE TABLE t (id uuid PRIMARY KEY, kind text NOT NULL CHECK (kind IN ('b','a')));";
    assert!(schema_rules(schema, &enum_config(Expect::Exact(vec!["a", "b"]))).is_empty());
}

#[test]
fn enum_column_without_a_check_is_reported() {
    let schema = "CREATE TABLE t (id uuid PRIMARY KEY, kind text NOT NULL CHECK (kind <> ''));";
    assert_eq!(
        schema_rules(schema, &enum_config(Expect::Exact(vec!["a"]))),
        [SchemaRule::EnumCheckMissing {
            table: "t".to_owned(),
            column: "kind".to_owned()
        }]
    );
}

#[test]
fn enum_check_that_differs_from_the_domain_reports_missing_and_extra_values() {
    let schema =
        "CREATE TABLE t (id uuid PRIMARY KEY, kind text,\n  CHECK (kind IN ('a','legacy')));";
    assert_eq!(
        schema_rules(schema, &enum_config(Expect::Exact(vec!["a", "b"]))),
        [SchemaRule::EnumCheckMismatch {
            table: "t".to_owned(),
            column: "kind".to_owned(),
            missing: vec!["b".to_owned()],
            extra: vec!["legacy".to_owned()],
        }]
    );
}

#[test]
fn enum_check_of_parsed_values_reports_only_values_the_domain_refuses() {
    fn accepts(value: &str) -> bool {
        value.parse::<ResourceKind>().is_ok()
    }
    let schema =
        "CREATE TABLE t (id uuid PRIMARY KEY, kind text CHECK (kind IN ('agent','bogus')));";
    assert_eq!(
        schema_rules(schema, &enum_config(Expect::Accepted(accepts))),
        [SchemaRule::EnumCheckMismatch {
            table: "t".to_owned(),
            column: "kind".to_owned(),
            missing: Vec::new(),
            extra: vec!["bogus".to_owned()],
        }]
    );
}

#[test]
fn an_enum_column_neither_cross_checked_nor_listed_is_reported() {
    let schema = "CREATE TABLE t (id uuid PRIMARY KEY, kind text CHECK (kind IN ('a')),\n  \
                  state text NOT NULL CHECK (state IN ('on','off')));";
    assert_eq!(
        schema_rules(schema, &enum_config(Expect::Exact(vec!["a"]))),
        [SchemaRule::EnumColumnUnmapped {
            table: "t".to_owned(),
            column: "state".to_owned()
        }]
    );
    let mut listed = enum_config(Expect::Exact(vec!["a"]));
    listed.unmapped_enums = vec![("t", "state", "no domain enum")];
    assert!(schema_rules(schema, &listed).is_empty());
}

#[test]
fn an_unmapped_entry_for_a_cross_checked_or_unchecked_column_is_stale() {
    let schema =
        "CREATE TABLE t (id uuid PRIMARY KEY, kind text CHECK (kind IN ('a')), note text);";
    let mut cfg = enum_config(Expect::Exact(vec!["a"]));
    cfg.unmapped_enums = vec![("t", "kind", "also configured"), ("t", "note", "no CHECK")];
    assert_eq!(
        schema_rules(schema, &cfg),
        [
            SchemaRule::StaleEnumExemption {
                table: "t".to_owned(),
                column: "kind".to_owned()
            },
            SchemaRule::StaleEnumExemption {
                table: "t".to_owned(),
                column: "note".to_owned()
            },
        ]
    );
}

#[test]
fn state_machine_and_ledger_columns_are_cross_checked_against_the_domain() {
    let config = workspace_config();
    for (table, column) in [
        ("api_keys", "state"),
        ("billing_operations", "state"),
        ("billing_operations", "settlement_contract"),
        ("async_jobs", "state"),
        ("managed_resources", "state"),
        ("managed_resource_bindings", "state"),
        ("responses", "status"),
        ("license_state", "state"),
        ("budget_accounts", "scope_kind"),
        ("identity_providers", "created_by_role"),
        ("request_rollups", "client_kind"),
    ] {
        assert!(
            config
                .enum_columns
                .iter()
                .any(|spec| spec.table == table && spec.column == column),
            "{table}.{column} is not cross-checked"
        );
    }
    for (table, column, reason) in UNMAPPED_ENUM_COLUMNS {
        assert!(!reason.trim().is_empty(), "{table}.{column} has no reason");
    }
    // The deployment admin-state machine was documentation-only and removed (ruling 215): the
    // column is the enabled/disabled pair, listed as unmapped with that reason.
    assert!(
        UNMAPPED_ENUM_COLUMNS
            .iter()
            .any(|(table, column, reason)| *table == "deployments"
                && *column == "admin_state"
                && reason.contains("ruling 215")),
        "deployments.admin_state is not listed as unmapped under ruling 215"
    );
}

#[test]
fn persisted_names_lists_every_variant_in_declaration_order() {
    assert_eq!(ChargePolicy::NAMES, ["billable", "metered_only"]);
    for name in ResourceKind::NAMES {
        assert_eq!(name.parse::<ResourceKind>().unwrap().as_str(), *name);
    }
}

#[test]
fn money_column_without_a_lower_bound_is_reported_and_a_signed_one_is_allowed() {
    let schema = "CREATE TABLE m (id uuid PRIMARY KEY, cost numeric NOT NULL, saved_cost numeric,\n  \
                  settled numeric CHECK (settled >= 0), unit_price numeric CHECK (unit_price > 0 AND unit_price < 9),\n  \
                  ratio numeric);";
    let mut cfg = enum_config(Expect::Exact(Vec::new()));
    cfg.enum_columns.clear();
    cfg.signed_money = vec![("m", "saved_cost")];
    assert_eq!(
        schema_rules(schema, &cfg),
        [SchemaRule::MoneyUnchecked {
            table: "m".to_owned(),
            column: "cost".to_owned()
        }]
    );
}
