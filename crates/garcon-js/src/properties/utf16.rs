use proptest::prelude::*;

use crate::utf16::{char_code_at, index_of, len, pad_end, slice, substring, truncate};

fn utf16_text() -> impl Strategy<Value = String> {
    let character = prop_oneof![
        prop::char::range('a', 'd'),
        prop::char::range('\u{e0}', '\u{e3}'),
        prop::char::range('\u{d7fe}', '\u{d7ff}'),
        prop::char::range('\u{e000}', '\u{e001}'),
        prop::char::range('\u{1f600}', '\u{1f603}'),
        prop::char::range('\u{10fffe}', '\u{10ffff}'),
    ];
    prop::collection::vec(character, 0..12).prop_map(String::from_iter)
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn whole_characters(units: &[u16], mut from: usize, mut to: usize) -> String {
    if from < to && is_low_surrogate(units[from]) {
        from += 1;
    }
    if from < to && to < units.len() && is_low_surrogate(units[to]) {
        to -= 1;
    }
    if from >= to {
        return String::new();
    }
    String::from_utf16(&units[from..to]).unwrap()
}

fn relative_index(index: isize, length: usize) -> usize {
    if index < 0 {
        length.saturating_sub(index.unsigned_abs())
    } else {
        index.unsigned_abs().min(length)
    }
}

proptest! {
    #[test]
    fn length_and_char_code_at_read_code_units(text in utf16_text(), extra in 0..3_usize) {
        let units = units(&text);
        prop_assert_eq!(len(&text), units.len());
        for index in 0..units.len() + extra {
            prop_assert_eq!(char_code_at(&text, index), units.get(index).copied(), "at {}", index);
        }
    }

    #[test]
    fn slice_keeps_the_code_units_javascript_keeps(
        text in utf16_text(),
        start in -14..14_isize,
        end in prop::option::of(-14..14_isize),
    ) {
        let units = units(&text);
        let from = relative_index(start, units.len());
        let to = end.map_or(units.len(), |end| relative_index(end, units.len()));
        prop_assert_eq!(slice(&text, start, end), whole_characters(&units, from, to));
    }

    #[test]
    fn substring_keeps_the_code_units_javascript_keeps(
        text in utf16_text(),
        start in -14..14_isize,
        end in prop::option::of(-14..14_isize),
    ) {
        let units = units(&text);
        let clamp = |index: isize| index.clamp(0, units.len() as isize) as usize;
        let start_index = clamp(start);
        let end_index = end.map_or(units.len(), clamp);
        let (from, to) = (start_index.min(end_index), start_index.max(end_index));
        prop_assert_eq!(substring(&text, start, end), whole_characters(&units, from, to));
    }

    #[test]
    fn truncate_keeps_the_longest_whole_prefix(text in utf16_text(), max_units in 0..16_usize) {
        let truncated = truncate(&text, max_units);
        prop_assert!(text.starts_with(truncated));
        let kept = len(truncated);
        prop_assert!(kept <= max_units);
        prop_assert!(kept + 1 >= max_units.min(len(&text)), "{} of {} units", kept, max_units);
    }

    #[test]
    fn index_of_finds_the_first_code_unit_offset(
        (text, needle) in utf16_text().prop_flat_map(|text| {
            let count = text.chars().count();
            (Just(text), 0..=count, 0..=count)
        }).prop_map(|(text, first, last)| {
            let needle: String =
                text.chars().skip(first.min(last)).take(first.abs_diff(last)).collect();
            (text, needle)
        }),
        unrelated in utf16_text(),
        use_unrelated in any::<bool>(),
    ) {
        let needle = if use_unrelated { unrelated } else { needle };
        let haystack = units(&text);
        let wanted = units(&needle);
        let expected = (0..=haystack.len()).find(|&at| haystack[at..].starts_with(&wanted));
        prop_assert_eq!(index_of(&text, &needle), expected);
    }

    #[test]
    fn pad_end_fills_to_the_target_length_in_code_units(
        text in utf16_text(),
        target_length in 0..20_usize,
        pad in utf16_text(),
    ) {
        let mut expected = units(&text);
        let filler = units(&pad);
        if !filler.is_empty() {
            let missing = target_length.saturating_sub(expected.len());
            expected.extend(filler.iter().cycle().take(missing));
        }
        if expected.last().is_some_and(|&unit| is_high_surrogate(unit)) {
            expected.pop();
        }
        let expected = String::from_utf16(&expected).unwrap();
        prop_assert_eq!(pad_end(&text, target_length, &pad).into_owned(), expected);
    }
}
