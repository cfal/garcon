//! JavaScript measures and slices strings in UTF-16 code units. Every limit,
//! truncation, offset, and index the ported code takes from `.length`,
//! `.slice`, `.substring`, `.charCodeAt`, or a regex match index goes through
//! this module.
//!
//! A JavaScript string can hold the lone surrogate that slicing a surrogate
//! pair in two produces, and a Rust `String` cannot. A boundary that would
//! split a pair drops the half pair instead, so the result keeps every
//! character and is never longer than the JavaScript result.

use std::borrow::Cow;
use std::cmp::Ordering;

/// `.length`: the number of UTF-16 code units.
pub fn len(text: &str) -> usize {
    // Every UTF-8 lead byte starts one code unit, and a four-byte lead starts a
    // second. Counting bytes into a `u8` per chunk vectorizes, which decoding
    // characters does not; 127 bytes count at most 254.
    text.as_bytes()
        .chunks(127)
        .map(|chunk| {
            let units: u8 = chunk
                .iter()
                .map(|&byte| u8::from(byte as i8 >= -0x40) + u8::from(byte >= 0xF0))
                .sum();
            usize::from(units)
        })
        .sum()
}

/// `String.prototype.charCodeAt(index)`: the UTF-16 code unit at `index`, or
/// `None` when `index` is past the end, where JavaScript yields `NaN`.
pub fn char_code_at(text: &str, index: usize) -> Option<u16> {
    let mut offset = 0;
    for character in text.chars() {
        let units = character.len_utf16();
        if index < offset + units {
            if units == 1 {
                // INFALLIBLE: a one-unit character is a BMP code point.
                return Some(character as u16);
            }
            let code_point = character as u32 - 0x1_0000;
            return Some(if index == offset {
                (0xD800 + (code_point >> 10)) as u16
            } else {
                (0xDC00 + (code_point & 0x3FF)) as u16
            });
        }
        offset += units;
    }
    None
}

/// The byte offset of UTF-16 code unit `index`. An index inside a surrogate
/// pair moves after the pair when the range starts there and before it when
/// the range ends there.
fn byte_offset(text: &str, index: usize, starts: bool) -> usize {
    let mut offset = 0;
    for (at, character) in text.char_indices() {
        let units = character.len_utf16();
        if index < offset + units {
            if index == offset {
                return at;
            }
            return if starts {
                at + character.len_utf8()
            } else {
                at
            };
        }
        offset += units;
    }
    text.len()
}

/// `String.prototype.slice(start, end)`. A negative index counts from the end
/// and `end` of `None` means the end of the string.
pub fn slice(text: &str, start: isize, end: Option<isize>) -> &str {
    let length = len(text) as isize;
    let start = if start < 0 {
        (length + start).max(0)
    } else {
        start.min(length)
    };
    let end = match end {
        None => length,
        Some(end) => {
            if end < 0 {
                (length + end).max(0)
            } else {
                end.min(length)
            }
        }
    };
    if start >= end {
        return "";
    }
    &text[byte_offset(text, start as usize, true)..byte_offset(text, end as usize, false)]
}

/// `String.prototype.substring(start, end)`: as `slice`, but the two indices
/// are swapped when `start` is the larger and both clamp to the string.
pub fn substring(text: &str, start: isize, end: Option<isize>) -> &str {
    let length = len(text) as isize;
    let start = start.clamp(0, length);
    let end = match end {
        None => length,
        Some(end) => end.clamp(0, length),
    };
    slice(text, start.min(end), Some(start.max(end)))
}

/// The longest prefix of at most `max_units` code units.
pub fn truncate(text: &str, max_units: usize) -> &str {
    slice(text, 0, isize::try_from(max_units).ok())
}

/// `String.prototype.indexOf(needle)`: the UTF-16 code unit where `needle`
/// starts, or `None` when the string does not contain it.
pub fn index_of(text: &str, needle: &str) -> Option<usize> {
    let at = text.find(needle)?;
    Some(len(&text[..at]))
}

/// `String.prototype.padEnd(target_length, pad)`.
pub fn pad_end<'a>(text: &'a str, target_length: usize, pad: &str) -> Cow<'a, str> {
    let missing = target_length.saturating_sub(len(text));
    if missing == 0 || pad.is_empty() {
        return Cow::Borrowed(text);
    }
    let pad_units = len(pad);
    let repeats = missing / pad_units;
    let tail = &pad[..byte_offset(pad, missing % pad_units, false)];
    let capacity = text
        .len()
        .saturating_add(repeats.saturating_mul(pad.len()))
        .saturating_add(tail.len());
    let mut padded = String::with_capacity(capacity);
    padded.push_str(text);
    for _ in 0..repeats {
        padded.push_str(pad);
    }
    padded.push_str(tail);
    Cow::Owned(padded)
}

/// The order `Array.prototype.sort` and `localeCompare`-free string
/// comparison use: by UTF-16 code unit. `str::cmp` orders astral characters
/// differently.
pub fn cmp(left: &str, right: &str) -> Ordering {
    // UTF-8 bytes sort in code point order, which is UTF-16 order except that a
    // surrogate pair sorts below U+E000..U+FFFF. Both strings agree before the
    // first differing byte, so it starts a character in both or continues the
    // same lead byte, and only a four-byte lead against EE or EF reverses.
    let differing = left
        .bytes()
        .zip(right.bytes())
        .find(|(left, right)| left != right);
    match differing {
        None => left.len().cmp(&right.len()),
        Some((left, right)) => match (left >= 0xF0, right >= 0xF0) {
            (true, false) if right >= 0xEE => Ordering::Less,
            (false, true) if left >= 0xEE => Ordering::Greater,
            _ => left.cmp(&right),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_in_code_units() {
        assert_eq!(len(""), 0);
        assert_eq!(len("abc"), 3);
        assert_eq!(len("\u{e9}"), 1);
        assert_eq!(len("\u{1F600}"), 2);
        assert_eq!(len("a\u{1F600}z"), 4);
    }

    #[test]
    fn reads_code_units() {
        assert_eq!(char_code_at("a\u{1F600}", 0), Some(97));
        assert_eq!(char_code_at("a\u{1F600}", 1), Some(0xD83D));
        assert_eq!(char_code_at("a\u{1F600}", 2), Some(0xDE00));
        assert_eq!(char_code_at("a\u{1F600}", 3), None);
        assert_eq!(char_code_at("\u{e9}", 0), Some(0xE9));
    }

    #[test]
    fn slices_with_negative_and_clamped_indices() {
        // The string is five code units: `a`, the pair, `c`, `d`.
        let text = "a\u{1F600}cd";
        assert_eq!(len(text), 5);
        assert_eq!(slice(text, 0, Some(3)), "a\u{1F600}");
        // An end inside the pair drops the pair.
        assert_eq!(slice(text, 0, Some(2)), "a");
        assert_eq!(slice(text, 0, Some(1)), "a");
        assert_eq!(slice(text, 1, None), "\u{1F600}cd");
        // A start inside the pair drops the pair.
        assert_eq!(slice(text, 2, Some(4)), "c");
        assert_eq!(slice(text, 3, Some(5)), "cd");
        assert_eq!(slice(text, -2, None), "cd");
        assert_eq!(slice(text, -9, Some(-1)), "a\u{1F600}c");
        assert_eq!(slice(text, 3, Some(2)), "");
        assert_eq!(slice(text, 9, None), "");
        assert_eq!(slice(text, 1, Some(3)), "\u{1F600}");
        assert_eq!(substring(text, 3, Some(1)), "\u{1F600}");
        assert_eq!(substring("abc", -5, Some(9)), "abc");
        assert_eq!(substring("abc", 2, None), "c");
        assert_eq!(truncate("a\u{1F600}bcd", 3), "a\u{1F600}");
        assert_eq!(truncate("a\u{1F600}bcd", 2), "a");
        assert_eq!(truncate("a\u{1F600}bcd", 4), "a\u{1F600}b");
        assert_eq!(truncate("abc", 9), "abc");
        assert_eq!(truncate("abc", 0), "");
    }

    #[test]
    fn finds_and_pads_in_code_units() {
        assert_eq!(index_of("a\u{1F600}cd", "c"), Some(3));
        assert_eq!(index_of("a\u{1F600}cd", "z"), None);
        assert_eq!(pad_end("17", 16, "0"), Cow::Borrowed("1700000000000000"));
        assert_eq!(pad_end("x", 2, "ab"), Cow::Borrowed("xa"));
        assert_eq!(pad_end("abc", 2, "-"), Cow::<str>::Borrowed("abc"));
        assert_eq!(
            pad_end("", 3, "\u{1F600}"),
            Cow::<str>::Borrowed("\u{1F600}")
        );
    }

    #[test]
    fn an_unrepresentably_large_truncation_limit_is_unbounded() {
        assert_eq!(truncate("abc", usize::MAX), "abc");
        assert_eq!(
            truncate("a\u{1F600}", isize::MAX as usize + 1),
            "a\u{1F600}"
        );
    }

    #[test]
    fn padding_reserves_only_the_bytes_it_appends() {
        let pad = "z".repeat(10_000);
        let Cow::Owned(padded) = pad_end("x", 10_000, &pad) else {
            panic!("expected to add padding");
        };
        assert_eq!(padded.len(), 10_000);
        assert_eq!(padded.capacity(), padded.len());

        let Cow::Owned(padded) = pad_end("x", 7, "\u{e9}\u{1F600}") else {
            panic!("expected to add padding");
        };
        assert_eq!(padded, "x\u{e9}\u{1F600}\u{e9}\u{1F600}");
        assert_eq!(padded.capacity(), padded.len());
    }

    #[test]
    fn orders_strings_by_code_unit() {
        assert_eq!(cmp("\u{5C}", "a"), Ordering::Less);
        assert_eq!(cmp("\u{FF5E}", "\u{1F600}"), Ordering::Greater);
        assert_eq!(cmp("\u{1F600}", "\u{E000}"), Ordering::Less);
        assert_eq!("\u{FF5E}".cmp("\u{1F600}"), Ordering::Less);
        let mut sorted = ["\u{FF5E}", "\u{5C}", "\u{1F600}", "a", "\u{E000}"];
        sorted.sort_by(|left, right| cmp(left, right));
        assert_eq!(sorted, ["\\", "a", "\u{1F600}", "\u{E000}", "\u{FF5E}"]);
    }

    /// Strings from characters at every UTF-8 length and UTF-16 ordering
    /// boundary, in prefix and suffix positions and across byte-count chunks.
    fn boundary_strings() -> Vec<String> {
        let characters = [
            '\0',
            'a',
            '\u{7F}',
            '\u{80}',
            '\u{E9}',
            '\u{7FF}',
            '\u{800}',
            '\u{D7FF}',
            '\u{E000}',
            '\u{FF5E}',
            '\u{FFFF}',
            '\u{10000}',
            '\u{1F600}',
            '\u{10FFFF}',
        ];
        let mut strings = vec![String::new()];
        for first in characters {
            strings.push(first.to_string());
            for second in characters {
                strings.push(format!("{first}{second}"));
                strings.push(format!("x{first}y{second}"));
            }
        }
        for character in characters {
            for padding in [124, 125, 126, 127, 253, 254] {
                strings.push(format!("{}{character}{character}", "p".repeat(padding)));
            }
        }
        strings
    }

    #[test]
    fn counts_every_boundary_string_as_its_code_units() {
        for text in boundary_strings() {
            assert_eq!(len(&text), text.encode_utf16().count(), "{text:?}");
        }
    }

    #[test]
    fn orders_every_boundary_pair_as_its_code_units() {
        let strings = boundary_strings();
        for left in &strings {
            for right in &strings {
                assert_eq!(
                    cmp(left, right),
                    left.encode_utf16().cmp(right.encode_utf16()),
                    "{left:?} {right:?}"
                );
            }
        }
    }
}
