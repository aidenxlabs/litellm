use std::time::Duration;

use litellm_util::duration::{
    DurationError, MONTH_SECS, YEAR_SECS, format_duration, parse_duration,
};

fn secs(value: u64) -> Result<Duration, DurationError> {
    Ok(Duration::from_secs(value))
}

fn nanos(value: u64) -> Result<Duration, DurationError> {
    Ok(Duration::from_nanos(value))
}

#[test]
fn every_unit_spelling_parses_to_its_length() {
    let cases: [(&[&str], Result<Duration, DurationError>); 10] = [
        (&["2nanos", "2nsec", "2ns"], nanos(2)),
        (&["2usec", "2us", "2µs"], nanos(2_000)),
        (&["2millis", "2msec", "2ms"], nanos(2_000_000)),
        (&["2seconds", "2second", "2secs", "2sec", "2s"], secs(2)),
        (&["2minutes", "2minute", "2mins", "2min", "2m"], secs(120)),
        (&["2hours", "2hour", "2hrs", "2hr", "2h"], secs(7_200)),
        (&["2days", "2day", "2d"], secs(172_800)),
        (&["2weeks", "2week", "2wks", "2wk", "2w"], secs(1_209_600)),
        (&["2months", "2month", "2M"], secs(5_260_032)),
        (&["2years", "2year", "2yrs", "2yr", "2y"], secs(63_115_200)),
    ];
    for (spellings, expected) in cases {
        for text in spellings {
            assert_eq!(parse_duration(text), expected, "{text}");
        }
    }
}

#[test]
fn month_is_30_44_days_and_year_is_365_25_days() {
    assert_eq!(MONTH_SECS, 2_630_016);
    assert_eq!(YEAR_SECS, 31_557_600);
    assert_eq!(parse_duration("1month"), secs(2_630_016));
    assert_eq!(parse_duration("1M"), secs(2_630_016));
    assert_eq!(parse_duration("13 months"), secs(13 * 2_630_016));
    assert_eq!(parse_duration("1200months"), secs(1_200 * 2_630_016));
    assert_eq!(parse_duration("1year"), secs(31_557_600));
    assert_eq!(parse_duration("100 years"), secs(3_155_760_000));
}

#[test]
fn compound_spans_add_up_with_or_without_separating_space() {
    assert_eq!(parse_duration("1h 30m"), secs(5_400));
    assert_eq!(parse_duration("1h30m"), secs(5_400));
    assert_eq!(parse_duration("2h 37min"), secs(9_420));
    assert_eq!(parse_duration("1m 1m"), secs(120));
    assert_eq!(
        parse_duration("1year 2months 3days 4h 5m 6s 7ms 8us 9ns"),
        Ok(Duration::new(37_091_538, 7_008_009))
    );
}

#[test]
fn whitespace_around_spans_and_inside_numbers_is_ignored() {
    assert_eq!(parse_duration(" 5s "), secs(5));
    assert_eq!(parse_duration("5 s"), secs(5));
    assert_eq!(parse_duration("\t1h\n30m"), secs(5_400));
    assert_eq!(parse_duration("1 0s"), secs(10));
}

#[test]
fn bare_zero_and_zero_spans_parse_to_zero() {
    assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
    assert_eq!(parse_duration("0s"), Ok(Duration::ZERO));
    assert_eq!(parse_duration("0ms 0h"), Ok(Duration::ZERO));
}

#[test]
fn decimal_fraction_parses_exactly_and_sub_nanosecond_is_overflow() {
    assert_eq!(parse_duration("4.2s"), Ok(Duration::new(4, 200_000_000)));
    assert_eq!(parse_duration("1.5h"), secs(5_400));
    assert_eq!(parse_duration("1.5min"), secs(90));
    assert_eq!(parse_duration("0.5ms"), nanos(500_000));
    assert_eq!(parse_duration("1.05s"), Ok(Duration::new(1, 50_000_000)));
    assert_eq!(parse_duration("1.5ns"), Err(DurationError::NumberOverflow));
    assert_eq!(
        parse_duration("0.0000000001s"),
        Err(DurationError::NumberOverflow)
    );
}

#[test]
fn empty_or_whitespace_only_text_is_empty_error() {
    assert_eq!(parse_duration(""), Err(DurationError::Empty));
    assert_eq!(parse_duration("   "), Err(DurationError::Empty));
}

#[test]
fn unknown_unit_is_unknown_unit_error_with_its_text_and_span() {
    assert_eq!(
        parse_duration("5parsecs"),
        Err(DurationError::UnknownUnit {
            start: 1,
            end: 8,
            unit: "parsecs".to_owned(),
            value: 5,
        })
    );
    assert_eq!(
        parse_duration("1h 5H"),
        Err(DurationError::UnknownUnit {
            start: 4,
            end: 5,
            unit: "H".to_owned(),
            value: 5,
        })
    );
}

#[test]
fn number_without_unit_is_missing_unit_error() {
    assert_eq!(
        parse_duration("15"),
        Err(DurationError::MissingUnit {
            offset: 2,
            value: 15
        })
    );
    assert_eq!(
        parse_duration("1h 15"),
        Err(DurationError::MissingUnit {
            offset: 5,
            value: 15
        })
    );
    assert_eq!(
        parse_duration("1.5"),
        Err(DurationError::MissingUnit {
            offset: 3,
            value: 1
        })
    );
}

#[test]
fn span_without_number_is_number_expected_error() {
    assert_eq!(parse_duration("h"), Err(DurationError::NumberExpected(0)));
    assert_eq!(
        parse_duration("1h min"),
        Err(DurationError::NumberExpected(3))
    );
    assert_eq!(parse_duration("-5s"), Err(DurationError::NumberExpected(0)));
}

#[test]
fn stray_character_is_invalid_character_error_at_its_offset() {
    assert_eq!(
        parse_duration("5s!"),
        Err(DurationError::InvalidCharacter(2))
    );
    assert_eq!(
        parse_duration("1,5s"),
        Err(DurationError::InvalidCharacter(1))
    );
    assert_eq!(
        parse_duration("1.s"),
        Err(DurationError::InvalidCharacter(1))
    );
}

#[test]
fn value_beyond_duration_range_is_number_overflow_error() {
    assert_eq!(
        parse_duration("18446744073709551616s"),
        Err(DurationError::NumberOverflow)
    );
    assert_eq!(
        parse_duration("18446744073709551615s 1s"),
        Err(DurationError::NumberOverflow)
    );
    assert_eq!(
        parse_duration("584542046091y"),
        Err(DurationError::NumberOverflow)
    );
    assert_eq!(
        parse_duration("18446744073709551615s"),
        Ok(Duration::from_secs(u64::MAX))
    );
}

#[test]
fn error_messages_explain_the_failure() {
    assert_eq!(DurationError::Empty.to_string(), "value was empty");
    assert_eq!(
        DurationError::MissingUnit {
            offset: 2,
            value: 15
        }
        .to_string(),
        "time unit needed, for example 15sec or 15ms"
    );
    assert_eq!(
        DurationError::UnknownUnit {
            start: 1,
            end: 3,
            unit: "xx".to_owned(),
            value: 1,
        }
        .to_string(),
        "unknown time unit \"xx\", supported units: ns, us/µs, ms, sec, min, hours, days, \
         weeks, months, years (and few variations)"
    );
    assert_eq!(
        DurationError::NumberExpected(3).to_string(),
        "expected number at 3"
    );
    assert_eq!(
        DurationError::InvalidCharacter(2).to_string(),
        "invalid character at 2"
    );
}

#[test]
fn format_writes_largest_unit_first_and_zero_as_0s() {
    let cases = [
        (Duration::ZERO, "0s"),
        (Duration::from_secs(1), "1s"),
        (Duration::from_secs(600), "10m"),
        (Duration::from_secs(9_420), "2h 37m"),
        (Duration::from_millis(32), "32ms"),
        (Duration::from_secs(MONTH_SECS), "1month"),
        (Duration::from_secs(2 * YEAR_SECS), "2years"),
        (
            Duration::new(37_091_538, 7_008_009),
            "1year 2months 3days 4h 5m 6s 7ms 8us 9ns",
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(format_duration(value).to_string(), expected);
    }
}

#[test]
fn formatted_duration_parses_back_to_the_same_value() {
    for value in [
        Duration::new(37_091_538, 7_008_009),
        Duration::from_secs(1_200 * MONTH_SECS),
        Duration::from_nanos(1),
        Duration::from_secs(u64::MAX),
    ] {
        assert_eq!(
            parse_duration(&format_duration(value).to_string()),
            Ok(value)
        );
    }
}
