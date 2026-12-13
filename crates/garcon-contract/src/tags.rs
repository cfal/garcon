use std::borrow::Cow;

use garcon_js::trim;
use indexmap::IndexSet;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct NormalizedTags(Vec<String>);

impl NormalizedTags {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_vec(self) -> Vec<String> {
        self.0
    }
}

impl<'de> Deserialize<'de> for NormalizedTags {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<String>::deserialize(deserializer)?;
        Ok(Self(normalize_tag_strings(raw.iter().map(String::as_str))))
    }
}

pub fn normalize_tag_slug(raw: &str) -> String {
    let lower = trim(raw).to_lowercase();
    let mut slug = String::new();
    let mut separator = false;
    let mut utf8 = [0; 4];
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            separator = false;
            slug.push(ch);
        } else if ch == '-' || trim(ch.encode_utf8(&mut utf8)).is_empty() {
            separator = true;
        }
    }
    slug
}

pub fn append_normalized_unique_tag<'a>(tags: &'a [String], raw_tag: &str) -> Cow<'a, [String]> {
    let normalized = normalize_tag_slug(raw_tag);
    if normalized.is_empty() || tags.iter().any(|tag| tag.to_lowercase() == normalized) {
        return Cow::Borrowed(tags);
    }
    let mut tags = tags.to_owned();
    tags.push(normalized);
    Cow::Owned(tags)
}

pub fn finalize_normalized_tags<'a>(tags: &'a [String], pending_tag: &str) -> Cow<'a, [String]> {
    append_normalized_unique_tag(tags, pending_tag)
}

pub fn normalize_tags(raw: &[Value]) -> Vec<String> {
    normalize_tag_strings(raw.iter().filter_map(Value::as_str))
}

pub(crate) fn deserialize_canonical_tags<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let raw = Vec::<String>::deserialize(deserializer)?;
    if normalize_tag_strings(raw.iter().map(String::as_str)) != raw {
        return Err(serde::de::Error::custom("expected canonical tags"));
    }
    Ok(raw)
}

pub(crate) fn normalize_tag_strings<'a>(raw: impl Iterator<Item = &'a str>) -> Vec<String> {
    let seen: IndexSet<_> = raw
        .map(normalize_tag_slug)
        .filter(|tag| !tag.is_empty())
        .collect();
    let mut normalized: Vec<_> = seen.into_iter().collect();
    normalized.sort();
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalized_tags_read_strings_only_and_round_trip() {
        let read: NormalizedTags = serde_json::from_value(json!([
            "Review Needed",
            "review-needed",
            "ops!",
            "",
            "\u{212a}"
        ]))
        .unwrap();
        assert_eq!(read.clone().into_vec(), ["k", "ops", "review-needed"]);
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(written, json!(["k", "ops", "review-needed"]));
        assert_eq!(
            serde_json::from_value::<NormalizedTags>(written).unwrap(),
            read
        );
        assert!(
            serde_json::from_value::<NormalizedTags>(json!([""]))
                .unwrap()
                .is_empty()
        );
        for value in [json!("ops"), json!([1]), json!(["ops", null]), json!(null)] {
            assert!(
                serde_json::from_value::<NormalizedTags>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn normalizes_whitespace_case_and_non_ascii_characters() {
        assert_eq!(
            normalize_tag_slug("\u{feff} A\u{a0}--Road! Map \u{212a} \u{130}\u{feff}"),
            "a-road-map-k-i"
        );
        assert_eq!(normalize_tag_slug("a\u{85}b"), "ab");
        assert_eq!(normalize_tag_slug(" ---!? "), "");
    }

    #[test]
    fn appends_only_new_slugs_and_normalizes_bulk_input() {
        let tags = ["DUP".to_owned()];
        assert!(matches!(
            append_normalized_unique_tag(&tags, " DuP "),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            finalize_normalized_tags(&tags, " New tag ").as_ref(),
            ["DUP", "new-tag"]
        );
        assert_eq!(
            normalize_tags(&[
                json!(" B b "),
                json!(false),
                json!("a"),
                json!("b-b"),
                json!("??")
            ]),
            ["a", "b-b"]
        );
    }
}
