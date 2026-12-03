//! Ports `server/legacy/server/controller/chats/recent-title-icons.ts`.

use std::{cell::RefCell, sync::LazyLock};

use garcon_js::is_safe_integer;
use indexmap::IndexSet;
use regress::Regex;

use crate::title_generator::RecentTitleIconSource;

pub const RECENT_TITLE_ICON_LIMIT: usize = 20;

pub fn extract_title_icons(title: &str) -> Vec<String> {
    static EMOJI: LazyLock<Regex> = LazyLock::new(|| {
        // INFALLIBLE: The pattern is extracted from the pinned emoji-regex package.
        Regex::new(include_str!("recent_title_icons/emoji-pattern.txt"))
            .expect("emoji-regex pattern")
    });
    let title: Vec<_> = title.encode_utf16().collect();
    EMOJI
        .find_from_ucs2(&title, 0)
        .map(|found| String::from_utf16_lossy(&title[found.range]))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

#[derive(Debug, thiserror::Error)]
#[error("Recent title icon capacity must be a positive integer.")]
pub struct InvalidRecentTitleIconCapacity;

pub struct RecentTitleIconStore {
    capacity: usize,
    icons: RefCell<IndexSet<String>>,
}

impl Default for RecentTitleIconStore {
    fn default() -> Self {
        Self {
            capacity: RECENT_TITLE_ICON_LIMIT,
            icons: RefCell::default(),
        }
    }
}

impl RecentTitleIconStore {
    pub fn new(capacity: f64) -> Result<Self, InvalidRecentTitleIconCapacity> {
        if !is_safe_integer(capacity) || capacity <= 0.0 {
            return Err(InvalidRecentTitleIconCapacity);
        }
        Ok(Self {
            capacity: capacity as usize,
            icons: RefCell::default(),
        })
    }

    pub fn record_title(&self, title: &str) {
        let mut icons = self.icons.borrow_mut();
        for icon in extract_title_icons(title) {
            icons.shift_remove(&icon);
            icons.insert(icon);
        }
        let overflow = icons.len().saturating_sub(self.capacity);
        icons.drain(..overflow);
    }
}

impl RecentTitleIconSource for RecentTitleIconStore {
    fn recent_icons(&self) -> Vec<String> {
        self.icons.borrow().iter().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_cases::{CaseError, javascript_number, replay, text};
    use serde_json::json;

    #[test]
    fn emoji_sequences_match_the_original() {
        replay(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/cases/recent-title-icons"
            ),
            |function, args| match function {
                "extractTitleIcons" => {
                    let title = text(function, args.first())?
                        .ok_or_else(|| CaseError::undeliverable("missing title"))?;
                    Ok(json!(extract_title_icons(title)))
                }
                "new RecentTitleIconStore" => {
                    let capacity = javascript_number(function, args.first())?;
                    RecentTitleIconStore::new(capacity)
                        .map(|_| json!({}))
                        .map_err(|error| CaseError::new("TypeError", error.to_string()))
                }
                _ => Err(CaseError::unhandled(function)),
            },
        );
    }

    #[test]
    fn title_icons_are_distinct_reordered_on_reuse_and_evicted_at_capacity() {
        let icons = RecentTitleIconStore::new(3.0).unwrap();
        icons.record_title("One 1\u{fe0f}\u{20e3} two 2\u{fe0f}\u{20e3} three 3\u{fe0f}\u{20e3}");
        icons.record_title("Touch 1\u{fe0f}\u{20e3} and add 4\u{fe0f}\u{20e3}");
        let mut snapshot = icons.recent_icons();
        assert_eq!(
            snapshot,
            [
                "4\u{fe0f}\u{20e3}",
                "1\u{fe0f}\u{20e3}",
                "3\u{fe0f}\u{20e3}"
            ]
        );
        snapshot.clear();
        assert_eq!(icons.recent_icons().len(), 3);
        assert!(RecentTitleIconStore::default().recent_icons().is_empty());
        for invalid in [0.0, 1.5, f64::NAN, f64::INFINITY] {
            assert!(RecentTitleIconStore::new(invalid).is_err());
        }
    }
}
