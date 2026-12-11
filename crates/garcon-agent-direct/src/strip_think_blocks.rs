use std::sync::LazyLock;

use regex::Regex;

static THINK_TAG_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<(/?)(?i-u:think)(?-u:\b)[^>]*>").expect("valid reasoning block expression")
});

pub fn strip_think_blocks(text: &str) -> String {
    let mut visible = String::new();
    let mut depth = 0;
    let mut flush_from = 0;
    for tag in THINK_TAG_PATTERN.captures_iter(text) {
        let closing = tag.get(1).is_some_and(|group| group.as_str() == "/");
        let tag = tag.get_match();
        if closing {
            if depth > 0 {
                depth -= 1;
            } else {
                visible.clear();
            }
            if depth == 0 {
                flush_from = tag.range().end;
            }
        } else {
            if depth == 0 {
                visible.push_str(&text[flush_from..tag.range().start]);
            }
            depth += 1;
        }
    }
    if depth == 0 {
        visible.push_str(&text[flush_from..]);
    }
    garcon_js::trim(&visible).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_tags_with_ascii_case_folding_and_ascii_word_boundaries() {
        assert_eq!(strip_think_blocks("a<THINK>r</think>b"), "ab");
        assert_eq!(strip_think_blocks("a<think\u{e9}>r</think>b"), "ab");
        assert_eq!(strip_think_blocks("a<thinking>b"), "a<thinking>b");
        assert_eq!(strip_think_blocks("a<th\u{131}nk>r</think>b"), "b");
    }
}
