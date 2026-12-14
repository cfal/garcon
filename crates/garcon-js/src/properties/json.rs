use proptest::prelude::*;
use serde_json::{Value, json};

use crate::json::{
    MAX_JSON_DEPTH, MAX_TRANSCRIPT_ENVELOPE_DEPTH, Opaque, check_depth, from_str,
    from_str_in_transcript_envelope, parse, parse_well_formed, stringify, to_vec,
};

#[derive(Clone, Debug)]
enum Piece {
    Character { character: char, escaped: bool },
    Surrogate { unit: u16, uppercase: bool },
    EscapedBackslash { unit: u16 },
}

fn piece() -> impl Strategy<Value = Piece> {
    let character = prop_oneof![
        prop::char::range('a', 'c'),
        prop::sample::select(vec![
            '"', '\\', '/', '\u{0}', '\n', '\u{1f}', '\u{d7ff}', '\u{e000}', '\u{fffd}',
        ]),
        prop::char::range('\u{1f600}', '\u{1f601}'),
    ];
    let unit = prop_oneof![
        0xD800..=0xDBFF_u16,
        0xDC00..=0xDFFF_u16,
        prop::sample::select(vec![0xD800_u16, 0xDBFF, 0xDC00, 0xDFFF]),
        Just(0xD83D_u16),
        Just(0xDE00_u16),
    ];
    prop_oneof![
        3 => (character, any::<bool>())
            .prop_map(|(character, escaped)| Piece::Character { character, escaped }),
        3 => (unit.clone(), any::<bool>())
            .prop_map(|(unit, uppercase)| Piece::Surrogate { unit, uppercase }),
        1 => unit.prop_map(|unit| Piece::EscapedBackslash { unit }),
    ]
}

fn string_token(pieces: &[Piece]) -> (String, Vec<u16>) {
    let mut token = String::from("\"");
    let mut units = Vec::new();
    for piece in pieces {
        match *piece {
            Piece::Character { character, escaped } => {
                let mut buffer = [0; 2];
                let encoded: &[u16] = character.encode_utf16(&mut buffer);
                units.extend_from_slice(encoded);
                if escaped {
                    for unit in encoded {
                        token.push_str(&format!("\\u{unit:04x}"));
                    }
                } else {
                    let quoted = serde_json::to_string(&character.to_string()).unwrap();
                    token.push_str(&quoted[1..quoted.len() - 1]);
                }
            }
            Piece::Surrogate { unit, uppercase } => {
                units.push(unit);
                token.push_str(&if uppercase {
                    format!("\\u{unit:04X}")
                } else {
                    format!("\\u{unit:04x}")
                });
            }
            Piece::EscapedBackslash { unit } => {
                let text = format!("\\u{unit:04X}");
                units.extend(text.encode_utf16());
                token.push('\\');
                token.push_str(&text);
            }
        }
    }
    token.push('"');
    (token, units)
}

fn nested_document(kinds: &[bool], noise: &str) -> String {
    let noise = serde_json::to_string(noise).unwrap();
    let mut text = String::new();
    for &object in kinds {
        if object {
            text.push_str(&format!("{{{noise}:"));
        } else {
            text.push_str(&format!("[{noise},"));
        }
    }
    text.push_str(&noise);
    for &object in kinds.iter().rev() {
        text.push(if object { '}' } else { ']' });
    }
    text
}

fn nesting() -> impl Strategy<Value = Vec<bool>> {
    prop_oneof![
        1..=8_usize,
        MAX_JSON_DEPTH - 2..=MAX_JSON_DEPTH + 2,
        MAX_TRANSCRIPT_ENVELOPE_DEPTH - 2..=MAX_TRANSCRIPT_ENVELOPE_DEPTH + 2,
    ]
    .prop_flat_map(|depth| prop::collection::vec(any::<bool>(), depth))
}

proptest! {
    #[test]
    fn an_unpaired_surrogate_escape_reads_as_a_replacement_character(
        pieces in prop::collection::vec(piece(), 0..10),
    ) {
        let (token, units) = string_token(&pieces);
        let expected = String::from_utf16_lossy(&units);
        prop_assert_eq!(from_str::<String>(&token).unwrap(), expected.clone(), "{}", token);

        let document = format!("{{{token}:[{token},{{\"key\":{token}}}]}}");
        let value = parse(&document).unwrap();
        let mut object = serde_json::Map::new();
        object.insert(expected.clone(), json!([expected, { "key": expected }]));
        prop_assert_eq!(&value, &Value::Object(object), "{}", document);
        prop_assert_eq!(&parse(&stringify(&value)).unwrap(), &value);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn depth_counts_open_containers_outside_strings(
        kinds in nesting(),
        noise in "[\\[\\]{}\"\\\\:,a]{0,4}",
    ) {
        let document = nested_document(&kinds, &noise);
        let depth = kinds.len();
        let within = depth <= MAX_JSON_DEPTH;
        prop_assert_eq!(check_depth(document.as_bytes()).is_ok(), within, "depth {}", depth);
        prop_assert_eq!(from_str::<Opaque>(&document).is_ok(), within, "depth {}", depth);
        prop_assert_eq!(
            from_str_in_transcript_envelope::<Opaque>(&document).is_ok(),
            depth <= MAX_TRANSCRIPT_ENVELOPE_DEPTH,
            "depth {}",
            depth
        );
    }
}

fn object_key() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-c]{0,3}",
        (0_u32..20).prop_map(|index| index.to_string()),
        prop::sample::select(vec!["01", "-1", "4294967294", "4294967295", "1.5"])
            .prop_map(str::to_owned),
    ]
}

fn document_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|number| json!(number)),
        any::<f64>().prop_map(|number| json!(number)),
        prop::sample::select(vec![
            0.0,
            -0.0,
            0.1,
            1.0,
            1e21,
            1e-7,
            5e-324,
            f64::MAX,
            9_007_199_254_740_993.0,
        ])
        .prop_map(|number| json!(number)),
        "[a-c\"\\\\/\u{0}\n\u{1f}\u{d7ff}\u{e000}\u{fffd}\u{1f600}]{0,6}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 32, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec((object_key(), inner), 0..6)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn a_javascript_serialized_document_reparses_to_the_same_value(value in document_value()) {
        let forwarded = Opaque::from_value(value);
        let bytes = to_vec(&forwarded).unwrap();
        let reparsed = parse_well_formed(std::str::from_utf8(&bytes).unwrap()).unwrap();
        prop_assert_eq!(&reparsed, forwarded.as_value());
        prop_assert_eq!(to_vec(&Opaque::from_ref(&reparsed)).unwrap(), bytes);
    }
}
