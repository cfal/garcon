use garcon_js::{json::from_str, unicode};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cases {
    properties: Vec<(u32, u8)>,
    final_sigma: Vec<(u32, u8)>,
    lowercase: Vec<(u32, String)>,
}

fn load() -> Cases {
    from_str(include_str!("../fixtures/unicode-semantics.json")).unwrap()
}

// The frozen table stores each mask once per consecutive code-point range.
fn masks(ranges: Vec<(u32, u8)>) -> impl Iterator<Item = (u32, u8)> {
    assert_eq!(ranges.last().unwrap().0, 0x11_0000);
    ranges
        .into_iter()
        .scan(0, |start, (end, mask)| {
            assert!(end > *start);
            let range = *start..end;
            *start = end;
            Some(range.map(move |code| (code, mask)))
        })
        .flatten()
}

#[test]
fn unicode_property_classes_for_every_scalar() {
    for (code, expected) in masks(load().properties) {
        let Some(character) = char::from_u32(code) else {
            assert_eq!(expected, 0, "U+{code:04X}");
            continue;
        };
        let category = unicode::category(character);
        let actual = u8::from(category.is_letter())
            | (u8::from(category.is_number()) << 1)
            | (u8::from(category.is_mark()) << 2)
            | (u8::from(category.is_format()) << 3)
            | (u8::from(unicode::is_white_space(character)) << 4)
            | (u8::from(unicode::is_extended_pictographic(character)) << 5)
            | (u8::from(unicode::is_emoji_component(character)) << 6);
        assert_eq!(actual, expected, "U+{code:04X}");
    }
}

#[test]
fn scalar_lowercase_and_final_sigma_contexts() {
    let Cases {
        final_sigma,
        lowercase,
        ..
    } = load();
    let mut changed = lowercase.into_iter().peekable();
    let sigma = '\u{03c2}';
    for (code, expected_context) in masks(final_sigma) {
        let Some(character) = char::from_u32(code) else {
            continue;
        };
        let original = character.to_string();
        let expected = changed
            .next_if(|(point, _)| *point == code)
            .map_or_else(|| original.clone(), |(_, mapped)| mapped);
        assert_eq!(original.to_lowercase(), expected, "U+{code:04X}");

        let before = format!("A\u{03a3}{character}").to_lowercase();
        let before_with_suffix = format!("A\u{03a3}{character}A").to_lowercase();
        let after = format!("{character}\u{03a3}").to_lowercase();
        let after_with_prefix = format!("A{character}\u{03a3}").to_lowercase();
        let actual_context = u8::from(before.chars().nth(1) == Some(sigma))
            | (u8::from(before_with_suffix.chars().nth(1) == Some(sigma)) << 1)
            | (u8::from(after.ends_with(sigma)) << 2)
            | (u8::from(after_with_prefix.ends_with(sigma)) << 3);
        assert_eq!(actual_context, expected_context, "U+{code:04X} final sigma");
    }
    assert!(changed.next().is_none());
}
