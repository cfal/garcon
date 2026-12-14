use std::fmt::Write;

use proptest::prelude::*;
use serde_json::json;

use crate::jsonc::{ParseError, ParseErrorCode, ParseOptions, parse};

fn append_comment(document: &mut String, comment: &str) -> ParseError {
    let offset = document.encode_utf16().count();
    document.push_str(comment);
    ParseError {
        code: ParseErrorCode::InvalidCommentToken,
        offset,
        length: comment.encode_utf16().count(),
    }
}

proptest! {
    #[test]
    fn comments_preserve_values_and_report_utf16_spans(
        text in ".{0,32}",
        labels in prop::collection::vec("[a-z]{1,12}", 1..6),
        enabled in any::<bool>(),
        newline in prop::sample::select(vec!["\n", "\r", "\r\n"]),
    ) {
        let name = format!("\u{10400} // \" /* {text} */ \\");
        let mut document = format!(r#"{{"name":{},"items":["#, json!(name));
        let mut comments = Vec::new();
        for label in &labels {
            comments.push(append_comment(&mut document, &format!("/*\u{10401} {label}*/")));
            write!(document, r#"{{"label":"{label}", "enabled":{enabled},}},"#).unwrap();
            comments.push(append_comment(&mut document, &format!("// {label} \u{10402}")));
            document.push_str(newline);
        }
        document.push_str(r#"],"extra":null,}"#);

        let items: Vec<_> = labels.iter()
            .map(|label| json!({"label": label, "enabled": enabled}))
            .collect();
        let expected = json!({"name": name, "items": items, "extra": null});
        let options = ParseOptions {
            disallow_comments: false,
            allow_trailing_comma: true,
            allow_empty_content: false,
        };
        let (value, errors) = parse(&document, options);
        prop_assert_eq!(errors, Vec::<ParseError>::new());
        prop_assert_eq!(value.as_ref(), Some(&expected));

        let strict = ParseOptions { disallow_comments: true, ..options };
        let (value, errors) = parse(&document, strict);
        prop_assert_eq!(errors, comments);
        prop_assert_eq!(value, Some(expected));
    }
}
