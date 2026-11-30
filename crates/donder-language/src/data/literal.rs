//! Literal parsing and the canonical spelling the printer writes. Parsing
//! accepts any decimal spelling of a number (`1`, `1.0`, `1.50`, `012`); saving
//! rewrites it in its canonical spelling.
use core::time::Duration;

/// The shortest decimal that reads back as `value`, always with a fraction:
/// `0.6`, `1.0`, `-2.5`. Rust's float `Display` already prints the shortest
/// round-tripping digits, without an exponent.
pub(crate) fn canonical_float(value: f32) -> String {
    let text = format!("{value}");
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// Seconds with at most nine decimals and no trailing zeros: `1s`, `0.25s`.
pub fn canonical_duration(value: Duration) -> String {
    let nanos = value.subsec_nanos();
    if nanos == 0 {
        format!("{}s", value.as_secs())
    } else {
        let fraction = format!("{nanos:09}");
        format!("{}.{}s", value.as_secs(), fraction.trim_end_matches('0'))
    }
}

/// Meters with at most six decimals and no trailing zeros: `0m`, `0.35m`,
/// `-1.2m`.
pub(crate) fn canonical_distance(micrometers: i64) -> String {
    let sign = if micrometers < 0 { "-" } else { "" };
    let magnitude = micrometers.unsigned_abs();
    let (meters, fraction) = (magnitude / 1_000_000, magnitude % 1_000_000);
    if fraction == 0 {
        format!("{sign}{meters}m")
    } else {
        let fraction = format!("{fraction:06}");
        format!("{sign}{meters}.{}m", fraction.trim_end_matches('0'))
    }
}

/// `text` without its `m`, possibly negative, as micrometers.
pub(super) fn distance(text: &str) -> Result<i64, String> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    let (meters, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let fraction = fraction.trim_end_matches('0');
    let invalid = || format!("`{text}m` is not a distance");
    if fraction.len() > 6 {
        return Err("distances are exact to the micrometer: at most six decimals".into());
    }
    let meters = meters.parse::<i64>().map_err(|_| invalid())?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<6}")
            .parse::<i64>()
            .map_err(|_| invalid())?
    };
    let magnitude = meters
        .checked_mul(1_000_000)
        .and_then(|value| value.checked_add(fraction))
        .ok_or_else(invalid)?;
    Ok(if negative { -magnitude } else { magnitude })
}

/// A float literal's value.
pub(super) fn float(text: &str) -> Result<f32, String> {
    text.parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("`{text}` is not a 32-bit float"))
}

pub(super) fn integer(text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .map_err(|_| format!("`{text}` is out of the integer range"))
}

/// Seconds typed by a person, in any decimal spelling and with or without the
/// `s`: `12.5s`, `12.50`, `012s`, `.5s`, `3.s`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    seconds(text.strip_suffix('s').unwrap_or(text))
}

/// Decimal seconds, exact to the nanosecond: a duration literal without its `s`.
pub(super) fn seconds(text: &str) -> Result<Duration, String> {
    let (seconds, fraction) = text.split_once('.').unwrap_or((text, ""));
    let fraction = fraction.trim_end_matches('0');
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (seconds.is_empty() && fraction.is_empty()) || !digits(seconds) || !digits(fraction) {
        return Err(format!("`{text}` is not a number of seconds"));
    }
    if fraction.len() > 9 {
        return Err("durations are exact to the nanosecond: at most nine decimals".into());
    }
    let seconds = if seconds.is_empty() {
        0
    } else {
        seconds
            .parse::<u64>()
            .map_err(|_| format!("`{text}` seconds is out of range"))?
    };
    let nanos = format!("{fraction:0<9}")
        .parse::<u32>()
        .map_err(|_| format!("`{text}` is not a number of seconds"))?;
    Ok(Duration::new(seconds, nanos))
}

/// A string token's text, quotes included, with its escapes decoded.
pub(crate) fn string(quoted: &str) -> Result<String, String> {
    let mut value = String::new();
    let mut characters = quoted[1..quoted.len() - 1].chars();
    let mut invalid = None;
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some('"') => value.push('"'),
                Some('\\') => value.push('\\'),
                Some('n') => value.push('\n'),
                Some('t') => value.push('\t'),
                other => {
                    invalid = Some(format!(
                        "`\\{}` is not an escape; use `\\\"`, `\\\\`, `\\n` or `\\t`",
                        other.map(String::from).unwrap_or_default()
                    ));
                }
            },
            character if character.is_control() => {
                invalid = Some("write control characters as `\\n` or `\\t`".into());
            }
            character => value.push(character),
        }
    }
    invalid.map_or(Ok(value), Err)
}
