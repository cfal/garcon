use std::cmp::Ordering;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Number(pub f64);

impl Number {
    pub fn to_js_string(self) -> String {
        number_to_string(self.0)
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Number, D::Error> {
        f64::deserialize(deserializer).map(Number)
    }
}

impl From<f64> for Number {
    fn from(value: f64) -> Number {
        Number(value)
    }
}

impl fmt::Display for Number {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&number_to_string(self.0))
    }
}

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let token = if self.0.is_finite() {
            number_to_string(self.0)
        } else {
            "null".to_owned()
        };
        serde_json::value::RawValue::from_string(token)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

pub fn number_to_string(value: f64) -> String {
    ryu_js::Buffer::new().format(value).to_owned()
}

pub fn string_to_number(text: &str) -> f64 {
    let value = trim(text);
    if value.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            return radix_digits(digits, radix);
        }
    }
    let (sign, magnitude) = match value.as_bytes()[0] {
        b'+' => (1.0, &value[1..]),
        b'-' => (-1.0, &value[1..]),
        _ => (1.0, value),
    };
    if magnitude.is_empty() || magnitude.starts_with(['+', '-']) {
        return f64::NAN;
    }
    if magnitude == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !magnitude
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        return f64::NAN;
    }
    sign * magnitude.parse::<f64>().unwrap_or(f64::NAN)
}

fn radix_digits(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
        return f64::NAN;
    }
    parse_int(digits, radix).unwrap_or(f64::NAN)
}

pub fn parse_int(text: &str, radix: u32) -> Option<f64> {
    if radix != 0 && !(2..=36).contains(&radix) {
        return None;
    }
    let mut rest = trim_start(text);
    let mut negative = false;
    match rest.chars().next() {
        Some('+') => rest = &rest[1..],
        Some('-') => {
            negative = true;
            rest = &rest[1..];
        }
        _ => {}
    }
    let mut radix = radix;
    let hex_prefix = rest.len() >= 2 && (rest.starts_with("0x") || rest.starts_with("0X"));
    if radix == 0 {
        if hex_prefix {
            radix = 16;
            rest = &rest[2..];
        } else {
            radix = 10;
        }
    } else if radix == 16 && hex_prefix {
        rest = &rest[2..];
    }
    let mut number = 0.0_f64;
    let mut digits: Vec<u64> = Vec::new();
    for character in rest.chars() {
        let digit = match character {
            '0'..='9' => u64::from(character as u8 - b'0'),
            'a'..='z' => u64::from(character as u8 - b'a') + 10,
            'A'..='Z' => u64::from(character as u8 - b'A') + 10,
            _ => break,
        };
        if digit >= u64::from(radix) {
            break;
        }
        number *= f64::from(radix);
        number += digit as f64;
        digits.push(digit);
    }
    if digits.is_empty() {
        return None;
    }
    if number >= 9007199254740992.0 {
        number = match radix {
            10 => parse_decimal(&digits),
            2 | 4 | 8 | 16 | 32 => parse_int_overflow(&digits, radix),
            _ => number,
        };
    }
    Some(if negative { -number } else { number })
}

fn parse_decimal(digits: &[u64]) -> f64 {
    let text: String = digits
        .iter()
        .map(|digit| char::from(b'0' + *digit as u8))
        .collect();
    text.parse().unwrap_or(f64::INFINITY)
}

fn parse_int_overflow(digits: &[u64], radix: u32) -> f64 {
    let radix = f64::from(radix);
    let mut number = 0.0_f64;
    let mut radix_multiplier = 1.0_f64;
    for digit in digits.iter().rev() {
        if radix_multiplier.is_infinite() {
            if *digit != 0 {
                return f64::INFINITY;
            }
        } else {
            number += *digit as f64 * radix_multiplier;
        }
        radix_multiplier *= radix;
    }
    number
}

pub fn math_round(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    if (-0.5..0.0).contains(&value) {
        return -0.0;
    }
    let magnitude = value.abs();
    let floor = magnitude.floor();
    let fraction = magnitude - floor;
    let rounds_up = if value < 0.0 {
        fraction > 0.5
    } else {
        fraction >= 0.5
    };
    let rounded = if rounds_up { floor + 1.0 } else { floor };
    if value < 0.0 { -rounded } else { rounded }
}

pub fn is_integer(value: f64) -> bool {
    value.is_finite() && value.trunc() == value
}

pub fn is_safe_integer(value: f64) -> bool {
    is_integer(value) && value.abs() <= 9007199254740991.0
}

pub fn is_finite_number(value: f64) -> bool {
    value.is_finite()
}

pub fn trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

pub fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_whitespace)
}

pub fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_whitespace)
}

pub fn is_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'
            | '\u{000A}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

pub fn array_index(key: &str) -> Option<u64> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    match key.parse::<u64>() {
        Ok(index) if index < u32::MAX as u64 => Some(index),
        _ => None,
    }
}

pub fn sort_object_keys(keys: &mut [String]) {
    keys.sort_by(
        |left, right| match (array_index(left), array_index(right)) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    );
}

pub fn encode_uri_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
    encoded
}

pub fn timer_delay(ms: f64) -> Duration {
    const MAX_DELAY_MS: f64 = i32::MAX as f64;
    let fallback = Duration::from_millis(1);
    if !(1.0..=MAX_DELAY_MS).contains(&ms) {
        return fallback;
    }
    Duration::try_from_secs_f64(ms.trunc() / 1000.0).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_uri_components_as_javascript_does() {
        assert_eq!(encode_uri_component(""), "");
        assert_eq!(
            encode_uri_component("ABCxyz019-_.!~*'()"),
            "ABCxyz019-_.!~*'()"
        );
        assert_eq!(
            encode_uri_component("a=b&c/d é😀% +;/?:@#&$,+*()=[]\"'<>#~"),
            "a%3Db%26c%2Fd%20%C3%A9%F0%9F%98%80%25%20%2B%3B%2F%3F%3A%40%23%26%24%2C%2B*()%3D%5B%5D%22'%3C%3E%23~"
        );
    }

    #[test]
    fn holds_the_delay_a_timer_holds() {
        for (ms, millis) in [
            (f64::NAN, 1),
            (f64::INFINITY, 1),
            (f64::NEG_INFINITY, 1),
            (-5.0, 1),
            (0.0, 1),
            (0.9, 1),
            (1.0, 1),
            (1.9, 1),
            (1500.7, 1500),
            (2_147_483_647.0, 2_147_483_647),
            (2_147_483_647.5, 1),
            (2_147_483_648.0, 1),
            (3e9, 1),
            (1e99, 1),
        ] {
            assert_eq!(timer_delay(ms), Duration::from_millis(millis), "{ms}");
        }
    }

    #[test]
    fn reads_numbers_as_javascript_does() {
        for (text, expected) in [
            ("", 0.0),
            ("  \u{feff}\u{a0}", 0.0),
            ("42", 42.0),
            (" 4.5 ", 4.5),
            ("+1.", 1.0),
            (".5", 0.5),
            ("1e2", 100.0),
            ("1E-2", 0.01),
            ("0x10", 16.0),
            ("0XfF", 255.0),
            ("0b11", 3.0),
            ("0O17", 15.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
            ("1e400", f64::INFINITY),
            ("-0", -0.0),
            ("9007199254740993", 9_007_199_254_740_992.0),
        ] {
            assert_eq!(string_to_number(text), expected, "{text:?}");
        }
        assert!(string_to_number("-0").is_sign_negative());
        for text in [
            "abc",
            "12px",
            "0b12",
            "1_000",
            "1 2",
            "1e",
            "e5",
            ".",
            "-.",
            "+0x1",
            "-0b1",
            "inf",
            "Infinityx",
            "\u{d66}",
            "--1",
            "++1",
            "-+1",
            "0x",
            "NaN",
            "nan",
            "infinity",
        ] {
            assert!(string_to_number(text).is_nan(), "{text:?}");
        }
        assert_eq!(string_to_number("-5"), -5.0);
        assert_eq!(string_to_number("+5"), 5.0);
    }

    #[test]
    fn writes_numbers_as_javascript_does() {
        for (value, expected) in [
            (1.0, "1"),
            (1.5, "1.5"),
            (0.5, "0.5"),
            (100.0, "100"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1e-7, "1e-7"),
            (1e-6, "0.000001"),
            (123e-20, "1.23e-18"),
            (1.5e300, "1.5e+300"),
            (5e-324, "5e-324"),
            (-1.5, "-1.5"),
            (-0.0, "0"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (0.0, "0"),
            (2_f64.powi(53), "9007199254740992"),
            (9007199254740993.0, "9007199254740992"),
            (1e23, "1e+23"),
            (1.5e20, "150000000000000000000"),
            (123456.789, "123456.789"),
            (f64::from_bits(0x4318_1996_d751_52d1), "1695883772318900.2"),
            (f64::from_bits(0x42af_c888_d706_b720), "17473074856795.562"),
        ] {
            assert_eq!(number_to_string(value), expected, "{value}");
        }
    }

    #[test]
    fn serializes_as_a_json_number_in_javascript_form() {
        let payload = StructWithNumber {
            duration: Number(1.0),
            tiny: Number(1e-7),
            big: Number(1e21),
            tie: Number(f64::from_bits(0x4318_1996_d751_52d1)),
        };
        assert_eq!(
            serde_json::to_string(&payload).unwrap(),
            "{\"duration\":1,\"tiny\":1e-7,\"big\":1e+21,\"tie\":1695883772318900.2}"
        );
        let array = vec![Number(f64::NAN), Number(f64::INFINITY), Number(-0.0)];
        assert_eq!(serde_json::to_string(&array).unwrap(), "[null,null,0]");
        assert_eq!(
            serde_json::to_value(Number(12.5)).unwrap(),
            serde_json::json!(12.5)
        );
        assert_eq!(
            serde_json::to_value(Number(1e21)).unwrap(),
            serde_json::json!(1e21)
        );
    }

    #[test]
    fn reads_a_json_number_as_a_javascript_double() {
        #[derive(Debug, PartialEq, Deserialize, Serialize)]
        struct Settings {
            min: Number,
            step: Number,
        }
        let settings: Settings = crate::json::from_str(r#"{"min":1,"step":0.5}"#).unwrap();
        assert_eq!(
            settings,
            Settings {
                min: Number(1.0),
                step: Number(0.5)
            }
        );
        assert_eq!(
            serde_json::to_string(&settings).unwrap(),
            r#"{"min":1,"step":0.5}"#
        );
        let big: Number = crate::json::from_str("9007199254740993").unwrap();
        assert_eq!(big, Number(9007199254740992.0));
        assert!(crate::json::from_str::<Number>("\"1\"").is_err());
        assert!(crate::json::from_str::<Number>("null").is_err());
    }

    #[derive(Serialize)]
    struct StructWithNumber {
        duration: Number,
        tiny: Number,
        big: Number,
        tie: Number,
    }

    #[test]
    fn parses_integers_from_a_numeric_prefix() {
        for (text, radix, expected) in [
            ("  0x1f", 0, Some(31.0)),
            ("  -42abc", 0, Some(-42.0)),
            ("zz", 0, None),
            ("99999999999999999999", 10, Some(1e20)),
            (
                "123456789012345678901234567890",
                10,
                Some(1.2345678901234568e29),
            ),
            ("1e3", 10, Some(1.0)),
            (" \u{00a0}77", 10, Some(77.0)),
            ("\u{feff}8", 10, Some(8.0)),
            ("\u{0085}8", 10, None),
            ("0x10", 16, Some(16.0)),
            ("0x10", 0, Some(16.0)),
            ("-0x10", 0, Some(-16.0)),
            ("+", 10, None),
            ("", 10, None),
            ("  +7.5", 10, Some(7.0)),
            ("37abc", 8, Some(31.0)),
            ("0b101", 0, Some(0.0)),
            ("0o17", 0, Some(0.0)),
        ] {
            assert_eq!(parse_int(text, radix), expected, "{text:?} radix {radix}");
        }
        assert!(parse_int("-0", 10).unwrap().is_sign_negative());
    }

    #[test]
    fn rounds_half_toward_positive_infinity() {
        for (value, expected) in [
            (2.5, 3.0),
            (-2.5, -2.0),
            (0.49999999999999994, 0.0),
            (4503599627370495.5, 4503599627370496.0),
        ] {
            assert_eq!(math_round(value), expected, "{value}");
        }
        for value in [-0.5, -0.49999999999999994] {
            assert_eq!(math_round(value), 0.0);
            assert!(math_round(value).is_sign_negative(), "{value}");
        }
        assert!(math_round(f64::NAN).is_nan());
        assert_eq!(math_round(f64::INFINITY), f64::INFINITY);
    }

    #[test]
    fn classifies_numbers_as_javascript_does() {
        for (value, integer, safe, finite) in [
            (0.0, true, true, true),
            (-0.0, true, true, true),
            (1.0, true, true, true),
            (-3.0, true, true, true),
            (-9007199254740991.0, true, true, true),
            (9007199254740991.0, true, true, true),
            (1e15, true, true, true),
            (9007199254740992.0, true, false, true),
            (1e21, true, false, true),
            (1e300, true, false, true),
            (0.5, false, false, true),
            (1e-7, false, false, true),
            (5e-324, false, false, true),
            (f64::NAN, false, false, false),
            (f64::INFINITY, false, false, false),
            (f64::NEG_INFINITY, false, false, false),
        ] {
            assert_eq!(is_integer(value), integer, "isInteger({value})");
            assert_eq!(is_safe_integer(value), safe, "isSafeInteger({value})");
            assert_eq!(is_finite_number(value), finite, "isFinite({value})");
        }
    }

    #[test]
    fn trims_javascript_whitespace() {
        assert_eq!(trim(" \t\n\u{feff}x\u{00a0}\u{3000}"), "x");
        assert_eq!(trim("\u{0085}x"), "\u{0085}x");
        assert_eq!(trim_start("  x  "), "x  ");
        assert_eq!(trim_end("  x  "), "  x");
    }

    #[test]
    fn orders_object_keys_as_javascript_enumerates_them() {
        let mut keys = ["x", "01", "10", "1", "4294967295", "4294967294", "9", "-1"]
            .map(String::from)
            .to_vec();
        sort_object_keys(&mut keys);
        assert_eq!(
            keys,
            ["1", "9", "10", "4294967294", "x", "01", "4294967295", "-1"]
        );
    }
}
