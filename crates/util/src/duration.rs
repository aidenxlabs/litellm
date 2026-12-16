//! The one duration grammar of the workspace: configuration keys, xtask flags and probes.
//!
//! A duration is a sequence of spans, each an integer (optionally with a decimal fraction)
//! followed by a unit, for example `"30s"`, `"1h 30m"`, `"2h37min"`, `"1.5s"`, `"13 months"`.
//! Whitespace may separate spans, and may sit between a number and its unit. The bare string
//! `"0"` is zero. Units (case-sensitive):
//!
//! * `nanos`, `nsec`, `ns`: nanoseconds
//! * `usec`, `us`, `µs`: microseconds
//! * `millis`, `msec`, `ms`: milliseconds
//! * `seconds`, `second`, `secs`, `sec`, `s`
//! * `minutes`, `minute`, `mins`, `min`, `m`
//! * `hours`, `hour`, `hrs`, `hr`, `h`
//! * `days`, `day`, `d`
//! * `weeks`, `week`, `wks`, `wk`, `w`
//! * `months`, `month`, `M`: [`MONTH_SECS`] (30.44 days)
//! * `years`, `year`, `yrs`, `yr`, `y`: [`YEAR_SECS`] (365.25 days)
//!
//! The grammar, the unit lengths and [`format_duration`]'s output are those of the humantime
//! 2.x crate this module replaces (ruling 229), so every value written before stays valid
//! with the same meaning.

use std::fmt;
use std::str::Chars;
use std::time::Duration;

/// Seconds in one month (30.44 days).
pub const MONTH_SECS: u64 = 2_630_016;
/// Seconds in one year (365.25 days).
pub const YEAR_SECS: u64 = 31_557_600;

const MINUTE_SECS: u64 = 60;
const HOUR_SECS: u64 = 3_600;
const DAY_SECS: u64 = 86_400;
const WEEK_SECS: u64 = DAY_SECS * 7;
const NANOS_PER_SEC: u64 = 1_000_000_000;

/// Why a duration did not parse. Offsets are byte offsets into the parsed text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DurationError {
    /// The text is empty or only whitespace.
    #[error("value was empty")]
    Empty,
    /// A character that is neither a digit, a letter, `µ`, `.` nor whitespace, or a `.`
    /// with no digit after it.
    #[error("invalid character at {0}")]
    InvalidCharacter(usize),
    /// A span starts with something other than a digit (`"h"`, `"2 hours min"`).
    #[error("expected number at {0}")]
    NumberExpected(usize),
    /// A number with no unit after it (`"15"`).
    #[error("time unit needed, for example {value}sec or {value}ms")]
    MissingUnit {
        /// Where the unit should start.
        offset: usize,
        /// The number before the missing unit.
        value: u64,
    },
    /// A unit outside the grammar (`"5parsecs"`).
    #[error(
        "unknown time unit {unit:?}, supported units: ns, us/µs, ms, sec, min, hours, days, \
         weeks, months, years (and few variations)"
    )]
    UnknownUnit {
        /// Start of the unit.
        start: usize,
        /// End (exclusive) of the unit.
        end: usize,
        /// The unit as written.
        unit: String,
        /// The number before the unit.
        value: u64,
    },
    /// The value does not fit a `Duration`, or is finer than one nanosecond (`"0.5ns"`).
    #[error(
        "number is too large or cannot be represented without a lack of precision \
         (values below 1ns are not supported)"
    )]
    NumberOverflow,
}

/// Parses `text` in the grammar of this module.
pub fn parse_duration(text: &str) -> Result<Duration, DurationError> {
    if text == "0" {
        return Ok(Duration::ZERO);
    }
    Parser {
        iter: text.chars(),
        src: text,
    }
    .parse()
}

/// `value` written in this module's grammar, largest unit first: `"2h 37m"`, `"32ms"`,
/// `"1year 2months 3days"`, `"0s"` for zero. Parsing the output gives `value` back.
pub fn format_duration(value: Duration) -> FormattedDuration {
    FormattedDuration(value)
}

/// The [`fmt::Display`] form of a duration; see [`format_duration`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormattedDuration(Duration);

impl fmt::Display for FormattedDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.as_secs();
        let nanos = u64::from(self.0.subsec_nanos());
        if secs == 0 && nanos == 0 {
            return f.write_str("0s");
        }
        let year_rest = secs % YEAR_SECS;
        let month_rest = year_rest % MONTH_SECS;
        let day_rest = month_rest % DAY_SECS;
        let parts = [
            (secs / YEAR_SECS, "year", true),
            (year_rest / MONTH_SECS, "month", true),
            (month_rest / DAY_SECS, "day", true),
            (day_rest / HOUR_SECS, "h", false),
            (day_rest % HOUR_SECS / MINUTE_SECS, "m", false),
            (day_rest % MINUTE_SECS, "s", false),
            (nanos / 1_000_000, "ms", false),
            (nanos / 1_000 % 1_000, "us", false),
            (nanos % 1_000, "ns", false),
        ];
        let mut started = false;
        for (count, unit, plural) in parts {
            if count == 0 {
                continue;
            }
            if started {
                f.write_str(" ")?;
            }
            write!(f, "{count}{unit}")?;
            if plural && count > 1 {
                f.write_str("s")?;
            }
            started = true;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Unit {
    Nanosecond,
    Microsecond,
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Unit {
    fn from_text(text: &str) -> Option<Self> {
        match text {
            "nanos" | "nsec" | "ns" => Some(Self::Nanosecond),
            "usec" | "us" | "µs" => Some(Self::Microsecond),
            "millis" | "msec" | "ms" => Some(Self::Millisecond),
            "seconds" | "second" | "secs" | "sec" | "s" => Some(Self::Second),
            "minutes" | "minute" | "min" | "mins" | "m" => Some(Self::Minute),
            "hours" | "hour" | "hr" | "hrs" | "h" => Some(Self::Hour),
            "days" | "day" | "d" => Some(Self::Day),
            "weeks" | "week" | "wk" | "wks" | "w" => Some(Self::Week),
            "months" | "month" | "M" => Some(Self::Month),
            "years" | "year" | "yr" | "yrs" | "y" => Some(Self::Year),
            _ => None,
        }
    }

    /// `count` of this unit as whole seconds plus nanoseconds (nanoseconds may exceed a second).
    fn whole(self, count: u64) -> Result<(u64, u64), DurationError> {
        Ok(match self {
            Self::Nanosecond => (0, count),
            Self::Microsecond => (0, mul(count, 1_000)?),
            Self::Millisecond => (0, mul(count, 1_000_000)?),
            Self::Second => (count, 0),
            Self::Minute => (mul(count, MINUTE_SECS)?, 0),
            Self::Hour => (mul(count, HOUR_SECS)?, 0),
            Self::Day => (mul(count, DAY_SECS)?, 0),
            Self::Week => (mul(count, WEEK_SECS)?, 0),
            Self::Month => (mul(count, MONTH_SECS)?, 0),
            Self::Year => (mul(count, YEAR_SECS)?, 0),
        })
    }

    /// `numerator / denominator` of this unit, which must come out exact: as nanoseconds
    /// up to minutes, as whole seconds from hours up.
    fn fraction(self, numerator: u64, denominator: u64) -> Result<(u64, u64), DurationError> {
        let exact = |per_unit: u64| div_exact(mul(numerator, per_unit)?, denominator);
        Ok(match self {
            Self::Nanosecond => return Err(DurationError::NumberOverflow),
            Self::Microsecond => (0, exact(1_000)?),
            Self::Millisecond => (0, exact(1_000_000)?),
            Self::Second => (0, exact(NANOS_PER_SEC)?),
            Self::Minute => (0, exact(MINUTE_SECS * NANOS_PER_SEC)?),
            Self::Hour => (exact(HOUR_SECS)?, 0),
            Self::Day => (exact(DAY_SECS)?, 0),
            Self::Week => (exact(WEEK_SECS)?, 0),
            Self::Month => (exact(MONTH_SECS)?, 0),
            Self::Year => (exact(YEAR_SECS)?, 0),
        })
    }
}

fn mul(left: u64, right: u64) -> Result<u64, DurationError> {
    left.checked_mul(right).ok_or(DurationError::NumberOverflow)
}

fn add(left: u64, right: u64) -> Result<u64, DurationError> {
    left.checked_add(right).ok_or(DurationError::NumberOverflow)
}

/// `value / divisor` when it divides evenly; a remainder means sub-nanosecond (or, from hours
/// up, sub-second) precision, which is refused.
fn div_exact(value: u64, divisor: u64) -> Result<u64, DurationError> {
    match value.checked_rem(divisor) {
        Some(0) => value
            .checked_div(divisor)
            .ok_or(DurationError::NumberOverflow),
        _ => Err(DurationError::NumberOverflow),
    }
}

/// `digits * 10 + digit`.
fn push_digit(digits: u64, digit: char) -> Result<u64, DurationError> {
    add(mul(digits, 10)?, digit_value(digit))
}

fn digit_value(digit: char) -> u64 {
    u64::from(digit) - u64::from('0')
}

fn is_unit_char(c: char) -> bool {
    c.is_ascii_alphabetic() || c == 'µ'
}

/// The decimal fraction of a span: `.25` is 25 / 100.
#[derive(Clone, Copy)]
struct Fraction {
    numerator: u64,
    denominator: u64,
}

/// What ended a number: the first character of its unit, or the end of the text.
struct NumberEnd {
    fraction: Option<Fraction>,
    unit_start: Option<char>,
    offset: usize,
}

struct Parser<'a> {
    iter: Chars<'a>,
    src: &'a str,
}

impl Parser<'_> {
    fn parse(mut self) -> Result<Duration, DurationError> {
        let mut count = self.first_digit()?.ok_or(DurationError::Empty)?;
        let mut out = Duration::ZERO;
        loop {
            let number = self.number(&mut count)?;
            let start = number.offset;
            let mut unit = String::new();
            unit.extend(number.unit_start);
            let mut end = self.offset();
            let mut next_count = None;
            while let Some(c) = self.iter.next() {
                match c {
                    '0'..='9' => {
                        next_count = Some(digit_value(c));
                        break;
                    }
                    c if c.is_whitespace() => break,
                    c if is_unit_char(c) => unit.push(c),
                    _ => return Err(DurationError::InvalidCharacter(end)),
                }
                end = self.offset();
            }
            add_span(&mut out, count, number.fraction, &unit, start, end)?;
            count = match next_count {
                Some(digit) => digit,
                None => match self.first_digit()? {
                    Some(digit) => digit,
                    None => return Ok(out),
                },
            };
        }
    }

    /// Skips whitespace to the first digit of a span; `None` at the end of the text.
    fn first_digit(&mut self) -> Result<Option<u64>, DurationError> {
        let offset = self.offset();
        for c in self.iter.by_ref() {
            match c {
                '0'..='9' => return Ok(Some(digit_value(c))),
                c if c.is_whitespace() => {}
                _ => return Err(DurationError::NumberExpected(offset)),
            }
        }
        Ok(None)
    }

    /// Reads the rest of a number whose first digit is in `count`; whitespace inside the
    /// number is skipped.
    fn number(&mut self, count: &mut u64) -> Result<NumberEnd, DurationError> {
        let mut offset = self.offset();
        while let Some(c) = self.iter.next() {
            match c {
                '0'..='9' => *count = push_digit(*count, c)?,
                c if c.is_whitespace() => {}
                c if is_unit_char(c) => {
                    return Ok(NumberEnd {
                        fraction: None,
                        unit_start: Some(c),
                        offset,
                    });
                }
                '.' => return self.fraction(offset),
                _ => return Err(DurationError::InvalidCharacter(offset)),
            }
            offset = self.offset();
        }
        Ok(NumberEnd {
            fraction: None,
            unit_start: None,
            offset,
        })
    }

    /// Reads the digits after a decimal point that sits at `offset`.
    fn fraction(&mut self, mut offset: usize) -> Result<NumberEnd, DurationError> {
        let mut numerator = 0u64;
        let mut denominator = 1u64;
        let mut unit_start = None;
        while let Some(c) = self.iter.next() {
            match c {
                '0'..='9' => {
                    denominator = mul(denominator, 10)?;
                    numerator = push_digit(numerator, c)?;
                }
                c if c.is_whitespace() => {}
                c if is_unit_char(c) => {
                    unit_start = Some(c);
                    break;
                }
                _ => return Err(DurationError::InvalidCharacter(offset)),
            }
            offset = self.offset();
        }
        if denominator == 1 {
            // No digit after the separator, as in "1.".
            return Err(DurationError::InvalidCharacter(offset));
        }
        Ok(NumberEnd {
            fraction: Some(Fraction {
                numerator,
                denominator,
            }),
            unit_start,
            offset,
        })
    }

    fn offset(&self) -> usize {
        self.src.len() - self.iter.as_str().len()
    }
}

/// Adds one span (`count`, its fraction and its unit text at `start..end`) to `out`.
fn add_span(
    out: &mut Duration,
    count: u64,
    fraction: Option<Fraction>,
    unit: &str,
    start: usize,
    end: usize,
) -> Result<(), DurationError> {
    if unit.is_empty() {
        return Err(DurationError::MissingUnit {
            offset: start,
            value: count,
        });
    }
    let Some(parsed) = Unit::from_text(unit) else {
        return Err(DurationError::UnknownUnit {
            start,
            end,
            unit: unit.to_owned(),
            value: count,
        });
    };
    let (secs, nanos) = parsed.whole(count)?;
    add_to(out, secs, nanos)?;
    if let Some(Fraction {
        numerator,
        denominator,
    }) = fraction
    {
        let (secs, nanos) = parsed.fraction(numerator, denominator)?;
        add_to(out, secs, nanos)?;
    }
    Ok(())
}

fn add_to(out: &mut Duration, secs: u64, nanos: u64) -> Result<(), DurationError> {
    let nanos = add(u64::from(out.subsec_nanos()), nanos)?;
    let secs = add(add(out.as_secs(), secs)?, nanos / NANOS_PER_SEC)?;
    let subsec = u32::try_from(nanos % NANOS_PER_SEC).map_err(|_| DurationError::NumberOverflow)?;
    *out = Duration::new(secs, subsec);
    Ok(())
}
