use proptest::prelude::*;

use crate::js::{Number, number_to_string, parse_int, string_to_number};

const TWO_TO_53: u64 = 9_007_199_254_740_992;

fn boundary_double() -> impl Strategy<Value = f64> {
    let anchor = prop::sample::select(vec![
        0.0,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        1e-7,
        1e-6,
        1e20,
        1e21,
    ]);
    (anchor, -4..=4_i64, any::<bool>()).prop_map(|(anchor, step, negative)| {
        let magnitude = f64::from_bits(anchor.to_bits().saturating_add_signed(step));
        if negative { -magnitude } else { magnitude }
    })
}

fn double() -> impl Strategy<Value = f64> {
    prop_oneof![
        3 => boundary_double(),
        1 => any::<u64>().prop_map(f64::from_bits),
        1 => any::<f64>(),
        1 => any::<i64>().prop_map(|value| value as f64),
        1 => (any::<i32>(), 0..=20_i32)
            .prop_map(|(digits, places)| f64::from(digits) / 10_f64.powi(places)),
    ]
}

fn finite_double() -> impl Strategy<Value = f64> {
    double().prop_filter("finite", |value| value.is_finite())
}

fn is_javascript_number_text(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once('e') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let whole_ok = match exponent {
        Some(_) => whole.len() == 1 && whole != "0" && digits(whole),
        None => digits(whole) && (whole == "0" || !whole.starts_with('0')),
    };
    let fraction_ok = fraction.is_none_or(|fraction| digits(fraction) && !fraction.ends_with('0'));
    let exponent_ok = exponent.is_none_or(|exponent| {
        exponent
            .strip_prefix(['+', '-'])
            .is_some_and(|magnitude| digits(magnitude) && !magnitude.starts_with('0'))
    });
    whole_ok && fraction_ok && exponent_ok
}

fn in_radix(mut value: u64, radix: u32, uppercase: bool) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = char::from_digit((value % u64::from(radix)) as u32, radix).unwrap();
        digits.push(if uppercase {
            digit.to_ascii_uppercase()
        } else {
            digit
        });
        value /= u64::from(radix);
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn number_to_string_reads_back_as_the_same_double(value in double()) {
        let text = number_to_string(value);
        let read = string_to_number(&text);
        prop_assert!(
            read == value || (read.is_nan() && value.is_nan()),
            "{value:?} ({:#x}) printed as {text} and read as {read:?}",
            value.to_bits()
        );
    }

    #[test]
    fn number_to_string_writes_the_ecmascript_grammar(value in finite_double()) {
        let text = number_to_string(value);
        prop_assert!(is_javascript_number_text(&text), "{value:?} printed as {text}");
        prop_assert_eq!(text.starts_with('-'), value < 0.0, "{}", text);
        let magnitude = value.abs();
        let exponential = value != 0.0 && (magnitude < 1e-6 || magnitude >= 1e21);
        prop_assert_eq!(text.contains('e'), exponential, "{}", text);
    }

    #[test]
    fn number_to_string_reads_back_around_javascript_whitespace(
        value in finite_double(),
        before in prop::sample::select(vec!["", " ", "\t\n\r", "\u{a0}", "\u{feff}", "\u{2028}"]),
        after in prop::sample::select(vec!["", "\u{b}\u{c}", "\u{1680}", "\u{2000}", "\u{3000}"]),
    ) {
        let text = format!("{before}{}{after}", number_to_string(value));
        prop_assert_eq!(string_to_number(&text), value, "{:?}", text);
    }

    #[test]
    fn a_number_serializes_as_its_javascript_text_and_reads_back(
        values in prop::collection::vec(double(), 0..4),
    ) {
        let numbers: Vec<Number> = values.iter().copied().map(Number).collect();
        let json = serde_json::to_string(&numbers).unwrap();
        let expected: Vec<String> = values
            .iter()
            .map(|&value| if value.is_finite() { number_to_string(value) } else { "null".into() })
            .collect();
        prop_assert_eq!(&json, &format!("[{}]", expected.join(",")));
        let finite: Vec<Number> =
            numbers.into_iter().filter(|number| number.0.is_finite()).collect();
        let json = serde_json::to_string(&finite).unwrap();
        let read: Vec<Number> = crate::json::from_str(&json).unwrap();
        prop_assert_eq!(read, finite);
    }

}

proptest! {
    #[test]
    fn parse_int_reads_a_safe_integer_written_in_its_radix(
        magnitude in prop_oneof![0..=TWO_TO_53, TWO_TO_53 - 8..=TWO_TO_53, 0..=64_u64],
        negative in any::<bool>(),
        radix in 2..=36_u32,
        uppercase in any::<bool>(),
        leading in prop::sample::select(vec!["", " ", "\u{a0}\t", "\u{feff}"]),
        trailing in prop::sample::select(vec!["", ".5", " 7", "_1", "-2", "+", "/"]),
    ) {
        let sign = if negative { "-" } else { "" };
        let text = format!("{leading}{sign}{}{trailing}", in_radix(magnitude, radix, uppercase));
        let expected = if negative { -(magnitude as f64) } else { magnitude as f64 };
        prop_assert_eq!(parse_int(&text, radix), Some(expected), "{:?} in radix {}", text, radix);
        if radix == 10 {
            prop_assert_eq!(parse_int(&text, 0), Some(expected), "{:?} without a radix", text);
        }
        if radix == 16 {
            let digits = in_radix(magnitude, radix, uppercase);
            let prefixed = format!("{leading}{sign}0x{digits}{trailing}");
            prop_assert_eq!(parse_int(&prefixed, 16), Some(expected), "{:?}", prefixed);
            prop_assert_eq!(parse_int(&prefixed, 0), Some(expected), "{:?}", prefixed);
        }
    }

    #[test]
    fn parse_int_reads_a_long_decimal_run_as_the_nearest_double(
        digits in prop_oneof![
            "[1-9][0-9]{15,40}",
            (TWO_TO_53 - 16..=TWO_TO_53 + 16).prop_map(|value| value.to_string()),
        ],
    ) {
        prop_assert_eq!(parse_int(&digits, 10), Some(digits.parse::<f64>().unwrap()));
    }
}
