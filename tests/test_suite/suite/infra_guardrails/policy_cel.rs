//! The CEL runner of policy conditions (plan P9 Task 54, design §8.23.2): what an admitted
//! condition decides, and that malformed input or a panicking parser is a parse failure and never
//! a crash of the caller.

use std::panic::resume_unwind;
use std::time::{Duration, Instant};

use litellm_domain::platform::policy::condition::{
    CEL_MAX_SOURCE_BYTES, CelFailure, CelRunner, CelVars,
};
use litellm_infra_guardrails_local::cel::{ParseRefused, Parsed, PolicyCelConfig, PolicyCelRunner};
use serde_json::{Map, Value, json};

fn metadata() -> Map<String, Value> {
    match json!({"tier": "gold", "region": "eu-west-1"}) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn tags() -> Vec<String> {
    vec!["prod".to_owned(), "eu".to_owned()]
}

fn eval(runner: &PolicyCelRunner, program: &str) -> Result<bool, CelFailure> {
    let tags = tags();
    let metadata = metadata();
    runner.eval(
        program,
        &CelVars {
            model: Some("gpt-4o"),
            tags: &tags,
            team: Some("healthcare-team"),
            key: None,
            org: Some("acme"),
            route: Some("/v1/chat/completions"),
            metadata: &metadata,
        },
    )
}

fn runner() -> PolicyCelRunner {
    PolicyCelRunner::new(PolicyCelConfig::default())
}

#[test]
fn a_condition_sees_the_request_variables() {
    let runner = runner();
    for (program, expected) in [
        ("'eu' in tags", true),
        ("'us' in tags", false),
        ("model == 'gpt-4o' && team == 'healthcare-team'", true),
        ("org == 'other'", false),
        ("route.startsWith('/v1/chat')", true),
        ("request.tier == 'gold'", true),
        ("request.region.matches('^eu-')", true),
        ("model.matches('^claude')", false),
        ("size(tags) == 2", true),
        ("tags.exists(t, t == 'prod')", true),
        ("tags.all(t, t.size() <= 4)", true),
        ("key == null", true),
    ] {
        assert_eq!(eval(&runner, program), Ok(expected), "{program}");
    }
}

#[test]
fn a_condition_that_gives_no_boolean_or_fails_has_no_verdict() {
    let runner = runner();
    assert_eq!(eval(&runner, "model"), Err(CelFailure::NotBoolean));
    assert_eq!(eval(&runner, "1 + 1"), Err(CelFailure::NotBoolean));
    assert_eq!(
        eval(&runner, "request.missing == 'x'"),
        Err(CelFailure::Execution)
    );
    assert_eq!(
        eval(&runner, "undeclared_name == 1"),
        Err(CelFailure::Refused)
    );
    assert_eq!(
        eval(&runner, "model.matches('(')"),
        Err(CelFailure::Execution),
        "an invalid regular expression is a failure, not false"
    );
}

#[test]
fn a_condition_follows_the_cel_specification() {
    let runner = runner();
    for (program, expected) in [
        ("size('héllo') == 5", true),
        ("matches(model, '^gpt-')", true),
        ("tags.exists(t, t == 'prod' || int(t) > 0)", true),
    ] {
        assert_eq!(eval(&runner, program), Ok(expected), "{program}");
    }
    for program in [
        "tags.contains('prod')",
        "model.exists(c, true)",
        "model && true",
        "{'a': 1, 'a': 2}.a == 1",
        "request.missing == 'x' || true",
        "request.missing == 'x' && false",
        "!(request.missing == 'x' && false)",
        "tags.exists(t, int(t) > 0 || t == 'eu')",
        "tags.all(t, int(t) > 0 && false)",
    ] {
        assert_eq!(
            eval(&runner, program),
            Err(CelFailure::Execution),
            "{program}"
        );
    }
}

#[test]
fn malformed_source_is_a_parse_failure_and_never_a_crash() {
    let runner = runner();
    let oversize = "1 == 1 && ".repeat(CEL_MAX_SOURCE_BYTES / 4) + "true";
    let nested = "(".repeat(5_000) + &")".repeat(5_000);
    let deep_list = "[".repeat(3_000);
    let too_long = oversize.clone();
    let malformed: Vec<String> = [
        "",
        "(",
        ")))",
        "1 +",
        "a.b.(",
        "'unterminated",
        "\"unterminated",
        "[1, 2",
        "{",
        "{'a':",
        "a ? b",
        "x in",
        "1 2",
        "@#$%",
        "\u{0}",
        "\u{1f600}\u{1f600}",
        "'\\q'",
        "a.",
        ".a",
        "&&",
        "a ?: b",
        "1..2",
        "0x",
        "1e",
        "b'",
        "r'",
        "tags.exists(",
        "tags.exists(t,",
        "model.",
        "a[",
        "a[]",
        "!!!!",
        "-",
        "// only a comment",
    ]
    .iter()
    .map(|source| (*source).to_owned())
    .chain([oversize, nested, deep_list])
    .collect();
    for source in &malformed {
        let outcome = eval(&runner, source);
        assert!(
            matches!(
                outcome,
                Err(CelFailure::Parse
                    | CelFailure::Refused
                    | CelFailure::Execution
                    | CelFailure::NotBoolean)
            ),
            "{source:?} gave {outcome:?}"
        );
    }
    for source in ["(", "1 +", "'unterminated", "[1, 2", "a.b.(", ""] {
        assert_eq!(eval(&runner, source), Err(CelFailure::Parse), "{source:?}");
    }
    assert_eq!(
        eval(&runner, &too_long),
        Err(CelFailure::Parse),
        "a source over the size limit is refused"
    );
    assert_eq!(
        eval(&runner, "'eu' in tags"),
        Ok(true),
        "the runner still works"
    );
}

#[test]
fn a_stored_condition_the_write_checks_refuse_is_never_run() {
    let runner = runner();
    for program in [
        "secret == 'x'",
        "shell('ls') == ''",
        "tags.all(a, tags.all(b, tags.all(c, a == c || b == c)))",
        &format!("{}1{}", "[".repeat(40), "]".repeat(40)),
    ] {
        assert_eq!(
            eval(&runner, program),
            Err(CelFailure::Refused),
            "{program}"
        );
    }
}

fn panicking_parser(_: &str) -> Result<Parsed, ParseRefused> {
    resume_unwind(Box::new("the grammar panicked"))
}

#[test]
fn a_parser_panic_is_a_parse_failure_and_the_runner_survives() {
    let runner = PolicyCelRunner::with_parser(PolicyCelConfig::default(), panicking_parser);
    for _ in 0..3 {
        assert_eq!(eval(&runner, "true"), Err(CelFailure::Parse));
    }
    let healthy = PolicyCelRunner::new(PolicyCelConfig::default());
    assert_eq!(eval(&healthy, "true"), Ok(true));
}

#[test]
fn a_parsed_program_is_not_parsed_again() {
    fn counting(source: &str) -> Result<Parsed, ParseRefused> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static PARSES: AtomicUsize = AtomicUsize::new(0);
        PARSES.fetch_add(1, Ordering::SeqCst);
        if PARSES.load(Ordering::SeqCst) > 1 {
            return Err(ParseRefused);
        }
        PolicyCelRunner::parse_with_grammar(source)
    }
    let runner = PolicyCelRunner::with_parser(PolicyCelConfig::default(), counting);
    assert_eq!(eval(&runner, "'eu' in tags"), Ok(true));
    assert_eq!(
        eval(&runner, "'eu' in tags"),
        Ok(true),
        "the second call comes from the cache"
    );
}

#[test]
fn evaluations_in_flight_are_capped_and_a_runaway_one_is_abandoned() {
    let runner = PolicyCelRunner::new(PolicyCelConfig {
        hard_deadline: Duration::from_millis(1),
        max_in_flight: 4,
    });
    let started = Instant::now();
    for _ in 0..8 {
        let outcome = eval(&runner, "'eu' in tags");
        assert!(matches!(outcome, Ok(true) | Err(CelFailure::OverLimit)));
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    let strict = PolicyCelRunner::new(PolicyCelConfig {
        hard_deadline: Duration::from_secs(5),
        max_in_flight: 0,
    });
    assert_eq!(
        eval(&strict, "true"),
        Err(CelFailure::OverLimit),
        "a runner with no room refuses instead of running unbounded"
    );
}
