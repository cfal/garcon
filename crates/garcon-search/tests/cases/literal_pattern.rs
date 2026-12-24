use garcon_js::{json::from_str, utf16};
use garcon_search::query::LiteralPattern;

type Probe = (String, Option<[usize; 2]>);

#[test]
fn compiled_literal_spans_match_frozen_unicode_cases() {
    let fixtures = include_str!("literal-pattern/probes.jsonl");
    let mut count = 0;
    for line in fixtures.lines() {
        let (literal, probes): (String, Vec<Probe>) = from_str(line).unwrap();
        let pattern = LiteralPattern::compile(&literal).unwrap();
        for (body, expected) in probes {
            let actual = pattern.first_span(&body).map(|range| {
                [
                    utf16::len(&body[..range.start]),
                    utf16::len(&body[..range.end]),
                ]
            });
            assert_eq!(actual, expected, "literal {literal:?}, body {body:?}");
            count += 1;
        }
    }
    assert_eq!(count, 8_281);
}
