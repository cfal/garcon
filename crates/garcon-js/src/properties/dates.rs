use proptest::prelude::*;

use crate::clock::{parse_iso_timestamp, to_iso_string};
use crate::date_parse::date_parse;

const DATE_LIMIT: i64 = 8_640_000_000_000_000;
const DAY_MS: i64 = 86_400_000;
const MAX_OFFSET_MINUTES: i64 = 23 * 60 + 59;
const YEAR_0_MS: i64 = -62_167_219_200_000;
const YEAR_10000_MS: i64 = 253_402_300_800_000;

fn boundary_instant() -> impl Strategy<Value = i64> {
    let anchor = prop::sample::select(vec![-DATE_LIMIT, YEAR_0_MS, 0, YEAR_10000_MS, DATE_LIMIT]);
    (anchor, -1_000..=1_000_i64)
        .prop_map(|(anchor, step)| (anchor + step).clamp(-DATE_LIMIT, DATE_LIMIT))
}

fn instant() -> impl Strategy<Value = i64> {
    prop_oneof![
        boundary_instant(),
        -DATE_LIMIT..=DATE_LIMIT,
        YEAR_0_MS..YEAR_10000_MS,
        0..=4_102_444_800_000_i64,
    ]
}

fn days_in_month(year: i64, month: u32) -> u32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn iso_year(year: i64) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        let sign = if year < 0 { '-' } else { '+' };
        format!("{sign}{:06}", year.unsigned_abs())
    }
}

proptest! {
    #[test]
    fn an_iso_string_reads_back_as_the_same_instant(epoch_ms in instant()) {
        let text = to_iso_string(epoch_ms).unwrap();
        prop_assert_eq!(parse_iso_timestamp(&text), Some(epoch_ms), "{}", text);
        prop_assert_eq!(date_parse(&text), Some(epoch_ms), "{}", text);
    }

    #[test]
    fn an_instant_outside_the_date_range_has_no_iso_string(
        beyond in prop_oneof![1..=1_000_i64, 1..=DATE_LIMIT],
        negative in any::<bool>(),
    ) {
        let epoch_ms = if negative { -DATE_LIMIT - beyond } else { DATE_LIMIT + beyond };
        prop_assert!(to_iso_string(epoch_ms).is_err());
    }

    #[test]
    fn a_calendar_date_reads_back_only_when_its_month_has_the_day(
        year in prop_oneof![
            -271_820..=275_759_i64,
            prop::sample::select(vec![-271_820, -1, 0, 1, 1_970, 9_999, 10_000, 275_759]),
        ],
        month in 1..=12_u32,
        day in prop_oneof![1..=31_u32, 28..=31_u32],
        hour in 0..24_u32,
        minute in 0..60_u32,
        second in 0..60_u32,
        millisecond in 0..1000_u32,
    ) {
        let text = format!(
            "{}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z",
            iso_year(year)
        );
        let parsed = parse_iso_timestamp(&text);
        if day <= days_in_month(year, month) {
            let epoch_ms = parsed.ok_or_else(|| TestCaseError::fail(format!("refused {text}")))?;
            prop_assert_eq!(to_iso_string(epoch_ms).unwrap(), text.clone());
            prop_assert_eq!(date_parse(&text), Some(epoch_ms), "{}", text);
        } else {
            prop_assert_eq!(parsed, None, "{}", text);
        }
    }

    #[test]
    fn february_29_exists_only_in_gregorian_leap_years(
        year in prop_oneof![
            -271_820..=275_759_i64,
            (-2_718..=2_757_i64).prop_map(|century| century * 100),
        ],
    ) {
        let text = format!("{}-02-29T00:00:00.000Z", iso_year(year));
        let leap = days_in_month(year, 2) == 29;
        prop_assert_eq!(parse_iso_timestamp(&text).is_some(), leap, "{}", text);
        let march = format!("{}-03-01T00:00:00.000Z", iso_year(year));
        if let Some(epoch_ms) = parse_iso_timestamp(&text) {
            prop_assert_eq!(parse_iso_timestamp(&march), Some(epoch_ms + DAY_MS));
        }
    }

    #[test]
    fn a_numeric_offset_names_the_instant_it_is_added_to(
        epoch_ms in prop_oneof![
            -(DATE_LIMIT - DAY_MS)..=DATE_LIMIT - DAY_MS,
            prop::sample::select(vec![-(DATE_LIMIT - DAY_MS), 0, DATE_LIMIT - DAY_MS]),
        ],
        offset_minutes in prop_oneof![
            -MAX_OFFSET_MINUTES..=MAX_OFFSET_MINUTES,
            prop::sample::select(vec![-MAX_OFFSET_MINUTES, -1, 0, 1, MAX_OFFSET_MINUTES]),
        ],
    ) {
        let wall = to_iso_string(epoch_ms + offset_minutes * 60_000).unwrap();
        let sign = if offset_minutes < 0 { '-' } else { '+' };
        let text = format!(
            "{}{sign}{:02}:{:02}",
            wall.strip_suffix('Z').unwrap(),
            offset_minutes.abs() / 60,
            offset_minutes.abs() % 60
        );
        prop_assert_eq!(parse_iso_timestamp(&text), Some(epoch_ms), "{}", text);
        prop_assert_eq!(date_parse(&text), Some(epoch_ms), "{}", text);
    }

    #[test]
    fn a_fraction_of_any_length_is_truncated_to_milliseconds(
        epoch_ms in instant(),
        digits in 1..=20_usize,
        extra in "[0-9]{17}",
    ) {
        let written = to_iso_string(epoch_ms).unwrap();
        let (seconds, milliseconds) = written.strip_suffix('Z').unwrap().rsplit_once('.').unwrap();
        let fraction = format!("{milliseconds}{extra}");
        let text = format!("{seconds}.{}Z", &fraction[..digits]);
        let dropped = milliseconds.parse::<i64>().unwrap() % 10_i64.pow(3 - digits.min(3) as u32);
        let expected = Some(epoch_ms - dropped);
        prop_assert_eq!(parse_iso_timestamp(&text), expected, "{}", text);
        if digits <= 9 {
            prop_assert_eq!(date_parse(&text), expected, "{}", text);
        }
    }
}
