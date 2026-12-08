use std::{cmp::Ordering, collections::HashSet};

use garcon_js::{collation::Collation, json::from_str};
use serde::Deserialize;

#[derive(Deserialize)]
struct Corpus {
    strings: Vec<String>,
    order: Vec<[String; 2]>,
    malformed: Vec<(String, String, i8, i8)>,
    han: HashSet<char>,
}

fn sign(byte: u8) -> Ordering {
    match byte {
        b'<' => Ordering::Less,
        b'=' => Ordering::Equal,
        b'>' => Ordering::Greater,
        _ => panic!("invalid comparison byte {byte}"),
    }
}

#[test]
fn english_collations_match_frozen_comparison_matrix() {
    let Corpus {
        strings,
        order,
        malformed,
        han,
    } = from_str(include_str!("../fixtures/english-collation.json")).unwrap();
    assert_eq!(order.len(), strings.len());
    assert!(strings.len() >= 290);
    assert_eq!(malformed.len(), 4);
    let modes = [Collation::english(), Collation::english_numeric_base()];
    let mut han_differences = [0; 2];

    for (index, (left, expected)) in strings.iter().zip(order).enumerate() {
        for (mode, (collator, expected)) in modes.iter().zip(expected).enumerate() {
            let right_sides = &strings[index..];
            assert_eq!(
                expected.len(),
                right_sides.len(),
                "row {index}, mode {mode}"
            );
            for (right, expected) in right_sides.iter().zip(expected.bytes()) {
                let actual = collator.compare(left, right);
                if actual == sign(expected) {
                    continue;
                }
                // The native ICU data intentionally retains its own Han ordering.
                let first_difference = left.chars().zip(right.chars()).find(|(a, b)| a != b);
                if first_difference.is_some_and(|(a, b)| han.contains(&a) && han.contains(&b)) {
                    han_differences[mode] += 1;
                } else {
                    assert_eq!(actual, sign(expected), "mode {mode}: {left:?} vs {right:?}");
                }
            }
        }
    }
    assert!(han_differences.iter().all(|&count| count > 0));

    for (json, projected, standard, numeric) in malformed {
        let rust: String = from_str(&json).unwrap();
        assert_eq!(rust, projected, "{json}");
        for (collator, expected) in modes.iter().zip([standard, numeric]) {
            assert_eq!(collator.compare(&rust, "a") as i8, expected, "{json}");
        }
    }
}
