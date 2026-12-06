//! Reading and writing JSON as JavaScript does (docs/rust/RULES.md, JSON).
//!
//! JSON text that comes from outside is read with [`from_str`] and
//! [`from_slice`], never with `serde_json`'s: a JavaScript string can hold a
//! lone surrogate and a Rust `String` cannot, so a lone `\\uD800`-`\\uDFFF`
//! escape becomes U+FFFD where `serde_json` fails the whole document. JSON
//! that came from outside and is written out again is an [`Opaque`]: it reads
//! every number as a JavaScript double and prints it as JavaScript prints it.
//!
//! Differences from the original are documented in the known-differences list.
//!
//! - A number beyond the `f64` range. `[1e400]`: the original reads an infinity
//!   and prints `[null]`; here it is a parse error.
//! - Nesting beyond [`MAX_JSON_DEPTH`] is a parse error, with a bounded allowance
//!   for transcript transport envelopes.
//! - A lone surrogate escape. `{"a":"\\ud800"}`: the original prints
//!   `{"a":"\\ud800"}`; here the string holds U+FFFD instead.
//!
//! JavaScript also lists the array-index keys of an object first, in numeric
//! order, where a `serde_json::Map` keeps insertion order. [`parse`] and
//! [`Opaque`] put them in the JavaScript order.

use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::Deref;

use memchr::{memchr, memchr2, memmem};
use serde::de::DeserializeOwned;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::ser::{CompactFormatter, Formatter};
use serde_json::{Map, Number, Value};

use crate::js::{Number as JsNumber, array_index, number_to_string, sort_object_keys};

/// Counts open containers, including the root. The limit leaves room for
/// recursive `Value` destruction on the smallest production thread stacks.
pub const MAX_JSON_DEPTH: usize = 3_072;

/// The deepest envelope is a reverse-CLI snapshot result: frame, dispatch
/// reply, snapshot, transcript page, messages, and entry. The row already
/// counts its own payload object.
const REVERSE_CLI_SNAPSHOT_OUTER_CONTAINERS: usize = 6;
pub const TRANSCRIPT_ENVELOPE_DEPTH_MARGIN: usize = REVERSE_CLI_SNAPSHOT_OUTER_CONTAINERS - 1;
pub const MAX_TRANSCRIPT_ENVELOPE_DEPTH: usize = MAX_JSON_DEPTH + TRANSCRIPT_ENVELOPE_DEPTH_MARGIN;

const SERDE_DEFAULT_DEPTH: usize = 128;
const DEEP_JSON_STACK_BYTES: usize = 16 * 1024 * 1024;
const JSON_STACK_RED_ZONE_BYTES: usize = 64 * 1024;
const JSON_STACK_SEGMENT_BYTES: usize = 2 * 1024 * 1024;

/// Reads JSON text that came from outside into `T`.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    from_slice(text.as_bytes())
}

fn from_str_with_surrogate_replacement<T: DeserializeOwned>(
    text: &str,
    replacement: SurrogateReplacement,
) -> Result<T, serde_json::Error> {
    deserialize(
        &replace_lone_surrogates(text.as_bytes(), replacement),
        MAX_JSON_DEPTH,
    )
}

/// Reads JSON bytes that came from outside into `T`.
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    deserialize_replacing_lone_surrogates(bytes, MAX_JSON_DEPTH)
}

/// Reads a transport or archive envelope containing a transcript row.
pub fn from_str_in_transcript_envelope<T: DeserializeOwned>(
    text: &str,
) -> Result<T, serde_json::Error> {
    from_slice_in_transcript_envelope(text.as_bytes())
}

/// Reads a transport or archive envelope containing a transcript row.
pub fn from_slice_in_transcript_envelope<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, serde_json::Error> {
    deserialize_replacing_lone_surrogates(bytes, MAX_TRANSCRIPT_ENVELOPE_DEPTH)
}

fn deserialize_replacing_lone_surrogates<T: DeserializeOwned>(
    bytes: &[u8],
    limit: usize,
) -> Result<T, serde_json::Error> {
    deserialize(
        &replace_lone_surrogates(bytes, SurrogateReplacement::Escape(b"\\uFFFD")),
        limit,
    )
}

/// Reads borrowed raw tokens without replacing escapes in their source text.
pub fn from_raw_str<'de, T: Deserialize<'de>>(text: &'de str) -> Result<T, serde_json::Error> {
    deserialize(text.as_bytes(), MAX_JSON_DEPTH)
}

/// Reads borrowed raw tokens from a transport envelope without replacing escapes.
pub fn from_raw_str_in_transcript_envelope<'de, T: Deserialize<'de>>(
    text: &'de str,
) -> Result<T, serde_json::Error> {
    deserialize(text.as_bytes(), MAX_TRANSCRIPT_ENVELOPE_DEPTH)
}

/// Supplies a raw-token parser with JSON whose lone-surrogate escapes have
/// been normalized, without changing byte offsets into the original text.
pub fn with_raw_transcript_envelope<T>(
    text: &str,
    parse: impl FnOnce(&str) -> Result<T, serde_json::Error>,
) -> Result<T, serde_json::Error> {
    let bytes = replace_lone_surrogates(text.as_bytes(), SurrogateReplacement::Escape(b"\\uFFFD"));
    let normalized =
        std::str::from_utf8(&bytes).map_err(<serde_json::Error as serde::de::Error>::custom)?;
    parse(normalized)
}

/// Validates a raw body like the ordinary JSON parser, including numeric
/// range, without allocating a value tree. RawValue alone skips that check.
pub fn validate_transcript_envelope(text: &str) -> Result<(), serde_json::Error> {
    deserialize::<Discard>(text.as_bytes(), MAX_TRANSCRIPT_ENVELOPE_DEPTH).map(|_| ())
}

struct Discard;

impl<'de> Deserialize<'de> for Discard {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        decoder.deserialize_any(Discard)
    }
}

impl<'de> serde::de::Visitor<'de> for Discard {
    type Value = Self;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut items: A) -> Result<Self, A::Error> {
        while items.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut keys: A) -> Result<Self, A::Error> {
        while keys.next_entry::<Self, Self>()?.is_some() {}
        Ok(self)
    }
}

fn deserialize<'de, T: Deserialize<'de>>(
    bytes: &'de [u8],
    limit: usize,
) -> Result<T, serde_json::Error> {
    let depth = nesting_depth(bytes, limit)?;
    let read = || {
        let mut decoder = serde_json::Deserializer::from_slice(bytes);
        if depth >= SERDE_DEFAULT_DEPTH {
            decoder.disable_recursion_limit();
        }
        let value = T::deserialize(&mut decoder)?;
        decoder.end()?;
        Ok(value)
    };
    if depth >= SERDE_DEFAULT_DEPTH {
        // Partial values (on malformed input or duplicate keys) can drop inside the parser.
        stacker::grow(DEEP_JSON_STACK_BYTES, read)
    } else {
        read()
    }
}

/// Checks the stored row depth of an already serialized JSON value.
pub fn check_depth(bytes: &[u8]) -> Result<(), serde_json::Error> {
    nesting_depth(bytes, MAX_JSON_DEPTH).map(|_| ())
}

fn nesting_depth(bytes: &[u8], limit: usize) -> Result<usize, serde_json::Error> {
    let mut depth = 0_usize;
    let mut max_depth = 0;
    let mut index = 0;
    'document: while let Some(&byte) = bytes.get(index) {
        index += 1;
        match byte {
            b'"' => {
                loop {
                    let Some(offset) = bytes
                        .get(index..)
                        .and_then(|tail| memchr2(b'"', b'\\', tail))
                    else {
                        // Unterminated strings are left for serde to report.
                        break 'document;
                    };
                    index += offset + 1;
                    if bytes[index - 1] == b'"' {
                        break;
                    }
                    index += 1;
                }
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > limit {
                    return Err(serde::de::Error::custom("recursion limit exceeded"));
                }
                max_depth = max_depth.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(max_depth)
}

/// Appends a typed JSON payload with stack space for deeply nested values.
pub fn to_writer<T: Serialize + ?Sized>(
    bytes: &mut Vec<u8>,
    value: &T,
) -> Result<(), serde_json::Error> {
    let start = bytes.len();
    let mut formatter = ShallowFormatter::default();
    let result = value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut *bytes,
        &mut formatter,
    ));
    if formatter.depth < SERDE_DEFAULT_DEPTH {
        return result;
    }
    // serde can recurse through raw Value maps inside typed envelopes. Retry
    // only the in-memory encoding, on a larger stack, before publishing bytes.
    bytes.truncate(start);
    stacker::grow(DEEP_JSON_STACK_BYTES, || {
        serde_json::to_writer(bytes, value)
    })
}

#[derive(Default)]
struct ShallowFormatter {
    depth: usize,
}

impl ShallowFormatter {
    fn enter(&mut self) -> io::Result<()> {
        self.depth += 1;
        if self.depth < SERDE_DEFAULT_DEPTH {
            Ok(())
        } else {
            Err(io::Error::other("JSON serialization needs stack space"))
        }
    }
}

impl Formatter for &mut ShallowFormatter {
    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        CompactFormatter.begin_array(writer)
    }

    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.depth -= 1;
        CompactFormatter.end_array(writer)
    }

    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        CompactFormatter.begin_object(writer)
    }

    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.depth -= 1;
        CompactFormatter.end_object(writer)
    }
}

/// Encodes a typed JSON payload with stack space for deeply nested values.
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = Vec::new();
    to_writer(&mut bytes, value)?;
    Ok(bytes)
}

/// Encodes a typed JSON payload with stack space for deeply nested values.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, serde_json::Error> {
    // INFALLIBLE: the serializer writes UTF-8.
    to_vec(value).map(|bytes| String::from_utf8(bytes).expect("serde_json writes UTF-8"))
}

/// Projects a typed payload to a value tree with stack space for deeply nested values.
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, serde_json::Error> {
    from_slice(&to_vec(value)?)
}

#[derive(Clone, Copy)]
enum SurrogateReplacement {
    Escape(&'static [u8; 6]),
    StringValue(bool),
    StringRange,
}

fn replace_lone_surrogates(input: &[u8], replacement: SurrogateReplacement) -> Cow<'_, [u8]> {
    let mut events = unpaired_surrogate_events(input);
    let Some(first) = events.next() else {
        return Cow::Borrowed(input);
    };
    let mut output = Vec::with_capacity(input.len());
    let mut copied = 0;
    let mut opening_quote = None;
    for event in std::iter::once(first).chain(events) {
        match event {
            SurrogateEvent::Escape {
                start,
                string_start,
            } => {
                if !matches!(replacement, SurrogateReplacement::Escape(_))
                    && opening_quote.is_none()
                {
                    opening_quote = Some((output.len() + (string_start - copied), string_start));
                }
                output.extend_from_slice(&input[copied..start]);
                let escaped = match replacement {
                    SurrogateReplacement::Escape(bytes) => bytes,
                    SurrogateReplacement::StringValue(_) | SurrogateReplacement::StringRange => {
                        b"\\uFFFD"
                    }
                };
                output.extend_from_slice(escaped);
                copied = start + 6;
            }
            SurrogateEvent::StringEnd { end, valid } => {
                // Do not hide malformed string syntax from serde.
                if let Some((quote, start)) = opening_quote.take()
                    && valid
                    && !is_object_key(&input[end..])
                    && input[start + 1..end - 1].iter().all(|&byte| byte >= 0x20)
                {
                    output.truncate(quote);
                    match replacement {
                        SurrogateReplacement::StringValue(marker) => {
                            output.extend_from_slice(if marker { b"true" } else { b"false" });
                        }
                        SurrogateReplacement::StringRange => {
                            // INFALLIBLE: writing a range to a Vec cannot fail.
                            write!(output, "\"{start}:{end}\"").expect("writing into memory");
                        }
                        SurrogateReplacement::Escape(_) => {
                            // INFALLIBLE: escape replacement never records an opening quote.
                            unreachable!()
                        }
                    }
                    copied = end;
                }
            }
        }
    }
    output.extend_from_slice(&input[copied..]);
    Cow::Owned(output)
}

/// Checks valid JSON text for unpaired surrogate escapes in string keys or values.
pub fn contains_unpaired_surrogate_escape(raw: &[u8]) -> bool {
    unpaired_surrogate_events(raw).next().is_some()
}

/// Transforms the well-formed chunks of a validated JSON string token,
/// retaining each lone UTF-16 code unit at the join.
pub fn map_json_string_chunks(
    token: &str,
    mut map: impl FnMut(&str, std::ops::Range<usize>) -> Result<String, Box<dyn std::error::Error>>,
) -> Result<String, Box<dyn std::error::Error>> {
    if !token.starts_with('"') || !token.ends_with('"') || token.len() < 2 {
        return Err("Expected a JSON string token".into());
    }
    let end = token.len() - 1;
    let mut output = String::from("\"");
    let mut copied = 1;
    let escapes = unpaired_surrogate_events(token.as_bytes()).filter_map(|event| match event {
        SurrogateEvent::Escape { start, .. } => Some(start),
        SurrogateEvent::StringEnd { .. } => None,
    });
    for at in escapes.chain(std::iter::once(end)) {
        let range = copied..at;
        let chunk: String = from_str(&format!("\"{}\"", &token[range.clone()]))?;
        let rendered = serde_json::to_string(&map(&chunk, range)?)?;
        output.push_str(&rendered[1..rendered.len() - 1]);
        if at != end {
            output.push_str(&token[at..at + 6].to_ascii_lowercase());
            copied = at + 6;
        }
    }
    output.push('"');
    Ok(output)
}

enum SurrogateEvent {
    Escape { start: usize, string_start: usize },
    StringEnd { end: usize, valid: bool },
}

fn unpaired_surrogate_events(input: &[u8]) -> impl Iterator<Item = SurrogateEvent> + '_ {
    let mut index = if memmem::find(input, b"\\u").is_some() {
        0
    } else {
        input.len()
    };
    let mut string_start = None;
    let mut has_unpaired = false;
    let mut valid = true;
    std::iter::from_fn(move || {
        while let Some(tail) = input.get(index..) {
            let Some(opening) = string_start else {
                index += memchr(b'"', tail)?;
                string_start = Some(index);
                valid = true;
                index += 1;
                continue;
            };
            index += memchr2(b'"', b'\\', tail)?;
            if input[index] == b'"' {
                string_start = None;
                index += 1;
                if std::mem::take(&mut has_unpaired) {
                    return Some(SurrogateEvent::StringEnd { end: index, valid });
                }
                continue;
            }
            let start = index;
            index += 2;
            if input.get(start + 1) != Some(&b'u') {
                valid &= matches!(
                    input.get(start + 1),
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't')
                );
                continue;
            }
            let Some(unit) = hex_escape(input, index) else {
                valid = false;
                continue;
            };
            index += 4;
            if !(0xD800..=0xDFFF).contains(&unit) {
                continue;
            }
            let paired = unit <= 0xDBFF
                && input.get(index..index + 2) == Some(b"\\u")
                && hex_escape(input, index + 2).is_some_and(|low| (0xDC00..=0xDFFF).contains(&low));
            if paired {
                index += 6;
            } else {
                has_unpaired = true;
                return Some(SurrogateEvent::Escape {
                    start,
                    string_start: opening,
                });
            }
        }
        None
    })
}

fn is_object_key(after_string: &[u8]) -> bool {
    after_string
        .iter()
        .find(|&&byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        == Some(&b':')
}

/// The code unit of the four hex digits of a `\\u` escape that starts at
/// `start`.
fn hex_escape(input: &[u8], start: usize) -> Option<u16> {
    let digits = input.get(start..start + 4)?;
    let mut unit = 0_u16;
    for digit in digits {
        unit = unit * 16 + (*digit as char).to_digit(16)? as u16;
    }
    Some(unit)
}

/// JSON that came from outside and is written out again: tool input, provider
/// payloads, stored rows.
///
/// It holds a value tree and reads every number as a JavaScript double, so an
/// integer beyond 2^53 is rounded as `JSON.parse` rounds it. It prints numbers
/// as JavaScript prints them: `1.0` prints as `1`, and an exponent carries its
/// `+`. A bare `serde_json::Value` prints `1.0` and keeps such an integer.
///
/// It dereferences to `serde_json::Value` for inspection; read a number with
/// [`as_number`], because no number in an `Opaque` is an integer type. It works
/// as a field of a derived `Serialize` and `Deserialize` struct. Serialize it
/// to text, a byte buffer, or a writer: `serde_json::to_value` reparses the
/// numbers and loses their form.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Opaque(Value);

impl Clone for Opaque {
    fn clone(&self) -> Self {
        Self(clone_value(&self.0))
    }
}

impl Opaque {
    /// The JSON value that came from `text`.
    pub fn parse(text: &str) -> Result<Opaque, serde_json::Error> {
        from_str(text)
    }

    /// The JSON value from an already parsed tree.
    pub fn from_value(value: Value) -> Opaque {
        let mut value = value;
        normalize(&mut value);
        Opaque(value)
    }

    /// Copies and normalizes a value borrowed from an external JSON tree.
    pub fn from_ref(value: &Value) -> Opaque {
        Self::from_value(clone_value(value))
    }

    /// The value tree.
    pub fn as_value(&self) -> &Value {
        &self.0
    }

    /// The value tree.
    pub fn into_value(mut self) -> Value {
        std::mem::take(&mut self.0)
    }
}

impl From<Value> for Opaque {
    fn from(value: Value) -> Opaque {
        Opaque::from_value(value)
    }
}

impl From<Opaque> for Value {
    fn from(opaque: Opaque) -> Value {
        opaque.into_value()
    }
}

impl Drop for Opaque {
    fn drop(&mut self) {
        drop_value(std::mem::take(&mut self.0));
    }
}

impl Deref for Opaque {
    type Target = Value;

    fn deref(&self) -> &Value {
        &self.0
    }
}

impl Serialize for Opaque {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AsJavaScript(&self.0, false).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Opaque {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Opaque, D::Error> {
        Value::deserialize(deserializer).map(Opaque::from_value)
    }
}

/// A value tree written as JavaScript writes it.
struct AsJavaScript<'a>(&'a Value, bool);

impl Serialize for AsJavaScript<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        stacker::maybe_grow(JSON_STACK_RED_ZONE_BYTES, JSON_STACK_SEGMENT_BYTES, || {
            self.serialize_value(serializer)
        })
    }
}

impl AsJavaScript<'_> {
    fn serialize_value<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Number(number) => JsNumber(as_number_of(number)).serialize(serializer),
            Value::String(value) => serializer.serialize_str(value),
            Value::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(&AsJavaScript(item, self.1))?;
                }
                sequence.end()
            }
            Value::Object(map) => {
                let mut object = serializer.serialize_map(Some(map.len()))?;
                let keys = if self.1 {
                    let mut keys: Vec<String> = map.keys().cloned().collect();
                    keys.sort_by(|left, right| crate::utf16::cmp(left, right));
                    sort_object_keys(&mut keys);
                    Some(keys)
                } else {
                    javascript_key_order(map)
                };
                match keys {
                    None => {
                        for (key, item) in map {
                            object.serialize_entry(key, &AsJavaScript(item, self.1))?;
                        }
                    }
                    Some(keys) => {
                        for key in keys {
                            // INFALLIBLE: every key comes from this map.
                            let item = map.get(&key).expect("the key comes from this map");
                            object.serialize_entry(&key, &AsJavaScript(item, self.1))?;
                        }
                    }
                }
                object.end()
            }
        }
    }
}

/// The JavaScript double a `serde_json` number holds.
fn as_number_of(number: &Number) -> f64 {
    // INFALLIBLE: `serde_json` parses only finite numbers into a `Value`.
    number.as_f64().unwrap_or(0.0)
}

/// Parses JSON text as `JSON.parse` does, for inspection.
pub fn parse(text: &str) -> Result<Value, serde_json::Error> {
    from_str::<Opaque>(text).map(Opaque::into_value)
}

/// Parses a transcript transport envelope for inspection.
pub fn parse_transcript_envelope(text: &str) -> Result<Value, serde_json::Error> {
    from_str_in_transcript_envelope::<Opaque>(text).map(Opaque::into_value)
}

/// Like [`parse`], but replaces each string value containing an unpaired
/// surrogate escape with a boolean so a string validator rejects it. Object
/// keys keep the usual U+FFFD normalization. Duplicate keys keep their last
/// value, as in `JSON.parse`.
pub fn parse_replacing_unpaired_surrogate_values(
    text: &str,
    replacement: bool,
) -> Result<Value, serde_json::Error> {
    from_str_with_surrogate_replacement::<Opaque>(
        text,
        SurrogateReplacement::StringValue(replacement),
    )
    .map(Opaque::into_value)
}

/// Keeps the envelope allowance while checking string positions in a transport frame.
pub fn parse_transcript_envelope_replacing_unpaired_surrogate_values(
    text: &str,
    replacement: bool,
) -> Result<Opaque, serde_json::Error> {
    deserialize::<Opaque>(
        &replace_lone_surrogates(
            text.as_bytes(),
            SurrogateReplacement::StringValue(replacement),
        ),
        MAX_TRANSCRIPT_ENVELOPE_DEPTH,
    )
}

/// Parses JSON and reports which named top-level string fields held an
/// unpaired surrogate escape before normalization. Field names must not
/// contain U+FFFD or NUL. Duplicate keys keep their last value.
pub fn parse_with_unpaired_surrogate_fields<const N: usize>(
    text: &str,
    fields: [&str; N],
) -> Result<(Value, [bool; N]), serde_json::Error> {
    let value = parse(text)?;
    let strings = fields.map(|name| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| text.contains('\u{fffd}'))
    });
    if strings.iter().all(Option::is_none) {
        return Ok((value, [false; N]));
    }
    let Cow::Owned(alternate) =
        replace_lone_surrogates(text.as_bytes(), SurrogateReplacement::Escape(b"\\u0000"))
    else {
        return Ok((value, [false; N]));
    };
    // The probe changes only unpaired escapes, not genuine U+FFFD or NUL.
    let alternate: Value = from_slice(&alternate)?;
    let unpaired = std::array::from_fn(|index| {
        strings[index].is_some()
            && strings[index] != alternate.get(fields[index]).and_then(Value::as_str)
    });
    Ok((value, unpaired))
}

/// Looks up ill-formed string tokens in already parsed JSON by selecting the
/// same value in the normalized and source-marked trees.
pub struct UnpairedSurrogateSources<'a> {
    text: &'a str,
    marked: Option<Value>,
}

impl<'a> UnpairedSurrogateSources<'a> {
    pub fn new(text: &'a str) -> Result<Self, serde_json::Error> {
        let marked =
            match replace_lone_surrogates(text.as_bytes(), SurrogateReplacement::StringRange) {
                Cow::Borrowed(_) => None,
                Cow::Owned(marked) => Some(from_slice(&marked)?),
            };
        Ok(Self { text, marked })
    }

    pub fn get(
        &self,
        normalized: &Value,
        select: impl Fn(&Value) -> Option<&Value>,
    ) -> Option<&'a str> {
        let candidate = select(normalized)?.as_str()?;
        if !candidate.contains('\u{fffd}') {
            return None;
        }
        // Only a source-range marker is numeric when the corresponding normal string has U+FFFD.
        let (start, end) = select(self.marked.as_ref()?)?.as_str()?.split_once(':')?;
        self.text
            .get(start.parse::<usize>().ok()?..end.parse::<usize>().ok()?)
    }
}

/// Parses JSON and retains the source token of any selected ill-formed string.
/// The paths name object properties without U+FFFD. As in JSON.parse, the last
/// occurrence of a duplicate property wins.
pub fn parse_with_unpaired_surrogate_sources<'a, const N: usize>(
    text: &'a str,
    paths: [&[&str]; N],
) -> Result<(Value, [Option<&'a str>; N]), serde_json::Error> {
    fn field<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
        path.iter().try_fold(value, |value, &name| value.get(name))
    }

    let value = parse(text)?;
    let candidates = paths.map(|path| {
        field(&value, path)
            .and_then(Value::as_str)
            .is_some_and(|value| value.contains('\u{fffd}'))
    });
    if candidates.iter().all(|candidate| !candidate) {
        return Ok((value, [None; N]));
    }
    let tokens = UnpairedSurrogateSources::new(text)?;
    let sources = paths.map(|path| tokens.get(&value, |tree| field(tree, path)));
    Ok((value, sources))
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &Value) -> String {
    // INFALLIBLE: writing to a `Vec` cannot fail.
    to_string(&AsJavaScript(value, false)).expect("serializing JSON into memory cannot fail")
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &Value) -> String {
    // INFALLIBLE: writing a value tree to memory cannot fail.
    serde_json::to_string_pretty(&AsJavaScript(value, false))
        .expect("serializing JSON into memory cannot fail")
}

/// Writes JSON with object keys sorted in UTF-16 order, after the numeric indexes.
pub fn stable_stringify(value: &Value) -> String {
    // INFALLIBLE: writing to a `Vec` cannot fail.
    to_string(&AsJavaScript(value, true)).expect("serializing JSON into memory cannot fail")
}

/// Copies a value tree without exhausting a worker stack on deep input.
pub fn clone_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => {
            stacker::maybe_grow(JSON_STACK_RED_ZONE_BYTES, JSON_STACK_SEGMENT_BYTES, || {
                Value::Array(items.iter().map(clone_value).collect())
            })
        }
        Value::Object(map) => {
            stacker::maybe_grow(JSON_STACK_RED_ZONE_BYTES, JSON_STACK_SEGMENT_BYTES, || {
                Value::Object(
                    map.iter()
                        .map(|(key, item)| (key.clone(), clone_value(item)))
                        .collect(),
                )
            })
        }
        leaf => leaf.clone(),
    }
}

/// Releases a raw value without recursively dropping its children on the caller's stack.
pub fn drop_value(mut value: Value) {
    let mut pending = Vec::new();
    loop {
        let next = match value {
            Value::Array(mut items) => {
                let first = items.pop();
                pending.append(&mut items);
                first
            }
            Value::Object(map) => {
                let mut entries = map.into_iter();
                let first = entries.next().map(|(_, item)| item);
                pending.extend(entries.map(|(_, item)| item));
                first
            }
            _ => None,
        };
        let Some(next) = next.or_else(|| pending.pop()) else {
            return;
        };
        value = next;
    }
}

/// Rewrites every number of `value` as a JavaScript double and puts the keys
/// of every object in the order JavaScript enumerates them.
pub fn normalize(value: &mut Value) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(map) => {
                if let Some(keys) = javascript_key_order(map) {
                    let mut source = std::mem::take(map);
                    for key in keys {
                        // INFALLIBLE: every key comes from this map.
                        if let Some(item) = source.swap_remove(&key) {
                            map.insert(key, item);
                        }
                    }
                }
                pending.extend(map.values_mut());
            }
            Value::Number(number) => *value = Value::from(as_number_of(number)),
            _ => {}
        }
    }
}

/// The keys of an object in the order JavaScript enumerates them, when that
/// is not the order they are stored in: array indexes ascending first, then
/// every other key where it was.
fn javascript_key_order(map: &Map<String, Value>) -> Option<Vec<String>> {
    let mut last_index: Option<u64> = None;
    let mut seen_other = false;
    for key in map.keys() {
        match array_index(key) {
            Some(index) => {
                if seen_other || last_index.is_some_and(|previous| previous > index) {
                    let mut keys: Vec<String> = map.keys().cloned().collect();
                    sort_object_keys(&mut keys);
                    return Some(keys);
                }
                last_index = Some(index);
            }
            None => seen_other = true,
        }
    }
    None
}

/// The number a JSON value holds, as JavaScript reads a `number`.
pub fn as_number(value: &Value) -> Option<f64> {
    value.as_number()?.as_f64()
}

/// Strict equality for JSON values. Arrays and objects compare by identity.
/// This also serves SameValueZero comparisons because JSON cannot hold NaN.
pub fn strictly_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Null, Value::Null) => true,
        (Value::Array(left), Value::Array(right)) => std::ptr::eq(left, right),
        (Value::Object(left), Value::Object(right)) => std::ptr::eq(left, right),
        _ => false,
    }
}

/// The string form of a JSON value, as in a JavaScript template literal.
pub fn to_js_string(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Null => Cow::Borrowed("null"),
        Value::Bool(value) => Cow::Borrowed(if *value { "true" } else { "false" }),
        Value::String(value) => Cow::Borrowed(value),
        Value::Number(_) => {
            // INFALLIBLE: every JSON number held by Value has a double representation.
            Cow::Owned(number_to_string(as_number(value).expect("JSON number")))
        }
        Value::Object(_) => Cow::Borrowed("[object Object]"),
        Value::Array(values) => Cow::Owned(
            values
                .iter()
                .map(|value| {
                    if value.is_null() {
                        Cow::Borrowed("")
                    } else {
                        to_js_string(value)
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
        ),
    }
}

/// Whether a JavaScript condition treats `value` as true. Zero and `NaN` are
/// the numbers it treats as false. No JSON value holds `NaN`: a double that is
/// not finite never becomes a `Value::Number`.
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(_) => {
            as_number(value).is_some_and(|number| number != 0.0 && !number.is_nan())
        }
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_values_strictly() {
        assert!(strictly_equal(&Value::from(404u64), &json!(404.0)));
        assert!(!strictly_equal(&json!({"a": 1}), &json!({"a": 1})));
        assert!(strictly_equal(&json!(0), &json!(0.0)));
        assert!(strictly_equal(&Value::Null, &Value::Null));
        assert!(!strictly_equal(&Value::Null, &json!(0)));
        let array = json!([1]);
        assert!(strictly_equal(&array, &array));
        assert!(!strictly_equal(&array, &json!([1])));
    }

    fn deep_document(depth: usize, opening: &str, closing: &str) -> String {
        format!("{}null{}", opening.repeat(depth), closing.repeat(depth))
    }

    #[test]
    fn deep_json_round_trips_and_drops_with_worker_stack_margin() {
        std::thread::Builder::new()
            // Leaves half of the default 2 MiB worker stack for its caller.
            .stack_size(1024 * 1024)
            .spawn(|| {
                for (opening, closing) in [("[", "]"), (r#"{"x":"#, "}")] {
                    for depth in [1_100, MAX_JSON_DEPTH] {
                        let input = deep_document(depth, opening, closing);
                        let value: Value = from_str(&input).unwrap();
                        let copy = clone_value(&value);
                        let mut bytes = b"prefix:".to_vec();
                        to_writer(&mut bytes, &value).unwrap();
                        assert_eq!(bytes, format!("prefix:{input}").into_bytes());
                        assert_eq!(stringify(&copy), input);
                        assert_eq!(stable_stringify(&copy), input);
                        let opaque: Opaque = from_slice(input.as_bytes()).unwrap();
                        assert_eq!(serde_json::to_string(&opaque).unwrap(), input);
                        assert_eq!(to_string(&opaque.clone()).unwrap(), input);
                        assert_eq!(stringify(&to_value(&opaque).unwrap()), input);
                        assert!(from_str::<Value>(&format!("{input}!")).is_err());
                        let child = deep_document(depth - 1, opening, closing);
                        let duplicate = format!(r#"{{"nested":{child},"nested":true}}"#);
                        assert_eq!(from_str::<Value>(&duplicate).unwrap()["nested"], true);
                        assert_eq!(
                            from_raw_str::<&serde_json::value::RawValue>(&input)
                                .unwrap()
                                .get(),
                            input
                        );
                        drop((value, copy, opaque));
                    }
                    let outside = deep_document(MAX_JSON_DEPTH + 1, opening, closing);
                    let error = from_str::<Value>(&outside).unwrap_err();
                    assert!(error.to_string().contains("recursion limit exceeded"));
                    assert!(from_raw_str::<&serde_json::value::RawValue>(&outside).is_err());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn transcript_envelope_round_trips_at_the_depth_limit_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                for (open, close) in [("[", "]"), (r#"{"nested":"#, "}")] {
                    let input = deep_document(MAX_TRANSCRIPT_ENVELOPE_DEPTH, open, close);
                    assert!(check_depth(input.as_bytes()).is_err());
                    let value = parse_transcript_envelope(&input).unwrap();
                    assert_eq!(stringify(&clone_value(&value)), input);
                    assert_eq!(to_string(&value).unwrap(), input);
                    let opaque: Opaque =
                        from_slice_in_transcript_envelope(input.as_bytes()).unwrap();
                    assert_eq!(stable_stringify(&opaque), input);
                    assert_eq!(
                        from_raw_str_in_transcript_envelope::<&serde_json::value::RawValue>(&input)
                            .unwrap()
                            .get(),
                        input
                    );
                    drop((value, opaque));
                    let outside = deep_document(MAX_TRANSCRIPT_ENVELOPE_DEPTH + 1, open, close);
                    assert!(parse_transcript_envelope(&outside).is_err());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn transcript_row_envelope_inventory_fits_the_budget_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                let content = deep_document(MAX_JSON_DEPTH - 2, "[", "]");
                let message = format!(
                    r#"{{"type":"tool-result","timestamp":"2026-01-01T00:00:00.000Z","toolId":"synthetic-tool","content":{content},"isError":false}}"#
                );
                let stored = format!(r#"{{"providerMeta":null,"value":{message}}}"#);
                assert_eq!(nesting_depth(stored.as_bytes(), MAX_JSON_DEPTH).unwrap(), MAX_JSON_DEPTH);
                drop(from_str::<Opaque>(&stored).unwrap());

                // Only fields on the row's ancestry affect the depth. Export,
                // handoff artifacts and search return text projections, not rows.
                let entry = format!(r#"{{"ordinal":1,"message":{message}}}"#);
                let page = format!(r#"{{"messages":[{entry}]}}"#);
                let snapshot = format!(r#"{{"transcript":{page}}}"#);
                let cli_result = |body: &str| {
                    format!(r#"{{"type":"result","id":"synthetic","value":{{"status":200,"body":{body}}}}}"#)
                };
                let document = r#"{"document":"synthetic render of the stored row"}"#;
                let search = r#"{"results":[{"snippets":[{"ordinal":1,"text":"synthetic indexed match"}]}]}"#;
                let envelopes = [
                    ("HTTP messages", page.clone()),
                    ("HTTP combined messages", page.clone()),
                    ("HTTP snapshot", snapshot.clone()),
                    ("WebSocket live batch", format!(r#"{{"type":"chat-messages","messages":[{entry}]}}"#)),
                    ("WebSocket replay batch", format!(r#"{{"type":"chat-subscribed","messages":[{entry}]}}"#)),
                    ("WebSocket reload reply", format!(r#"{{"type":"chat-reloaded","messages":[{entry}]}}"#)),
                    ("producer notification", format!(r#"{{"type":"producer","notification":{{"event":{{"type":"rows","rows":[{{"message":{message}}}]}}}}}}"#)),
                    ("history.next result", format!(r#"{{"type":"result","value":{{"done":false,"rows":[{{"message":{message}}}]}}}}"#)),
                    ("reverse CLI messages result", cli_result(&page)),
                    ("reverse CLI snapshot result", cli_result(&snapshot)),
                    ("HTTP search", search.to_owned()),
                    ("reverse CLI search result", cli_result(search)),
                    ("share message line", message.clone()),
                    ("legacy share document", format!(r#"{{"messages":[{message}]}}"#)),
                    ("HTTP public share page", format!(r#"{{"snapshot":{{"messages":[{message}]}}}}"#)),
                    ("HTTP export", document.to_owned()),
                    ("reverse CLI export result", cli_result(document)),
                    ("reverse CLI handoff artifact result", cli_result(document)),
                ];
                let mut deepest = ("stored row", MAX_JSON_DEPTH);
                for (name, wire) in envelopes {
                    let depth = nesting_depth(wire.as_bytes(), usize::MAX).unwrap();
                    if depth > deepest.1 {
                        deepest = (name, depth);
                    }
                    let decoded: Opaque = from_str_in_transcript_envelope(&wire)
                        .unwrap_or_else(|error| panic!("{name}: depth {depth}: {error}"));
                    assert_eq!(to_string(&decoded).unwrap(), wire, "{name}");
                }
                assert_eq!(deepest, ("reverse CLI snapshot result", MAX_TRANSCRIPT_ENVELOPE_DEPTH));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn delimiters_and_escaped_quotes_in_string_tokens_do_not_count_toward_depth() {
        let leaf = r#""escaped\"[{\\"#.to_owned() + &"[".repeat(MAX_JSON_DEPTH) + "\"";
        let input = "[".repeat(MAX_JSON_DEPTH) + &leaf + &"]".repeat(MAX_JSON_DEPTH);
        assert_eq!(stringify(&parse(&input).unwrap()), input);
    }

    #[test]
    fn scans_past_large_string_spans_without_losing_escape_parity() {
        let span = "A".repeat(4 * 1024 * 1024);
        let input = format!(
            r#"{{"image":"{span}","escaped":"\\ud800\"[","paired":"\ud83d\ude80","bad":"\ud800"}}"#
        );
        let (value, flags) =
            parse_with_unpaired_surrogate_fields(&input, ["escaped", "paired", "bad"]).unwrap();
        assert_eq!(value["image"], span);
        assert_eq!(value["escaped"], "\\ud800\"[");
        assert_eq!(value["paired"], "\u{1f680}");
        assert_eq!(value["bad"], "\u{fffd}");
        assert_eq!(flags, [false, false, true]);

        let malformed = format!("{{\"bad\":\"{span}\n\\ud800\"}}");
        let normal_error = parse(&malformed).unwrap_err();
        let marker_error =
            parse_replacing_unpaired_surrogate_values(&malformed, false).unwrap_err();
        assert_eq!(normal_error.to_string(), marker_error.to_string());
    }

    #[test]
    fn a_condition_reads_the_json_values_as_javascript_does() {
        for (text, truthy) in [
            ("null", false),
            ("false", false),
            ("true", true),
            ("0", false),
            ("-0", false),
            ("0.0", false),
            ("5e-324", true),
            ("1e308", true),
            ("-1", true),
            ("18446744073709551616", true),
            ("9007199254740993", true),
            ("\"\"", false),
            ("\"0\"", true),
            ("\"false\"", true),
            ("\" \"", true),
            ("[]", true),
            ("{}", true),
            ("[0]", true),
            ("{\"a\":null}", true),
        ] {
            assert_eq!(is_truthy(&parse(text).unwrap()), truthy, "{text}");
        }
        // A double that is not finite is no JSON number.
        assert_eq!(Value::from(f64::NAN), Value::Null);
        assert_eq!(Value::from(f64::INFINITY), Value::Null);
    }

    #[test]
    fn parses_and_keeps_json_shapes() {
        let value = parse(r#"{"a":[1,"two",true,null],"b":{"c":{}}}"#).unwrap();
        assert_eq!(
            value,
            json!({"a": [1.0, "two", true, null], "b": {"c": {}}})
        );
        assert!(parse("{").is_err());
        assert!(parse("[1,]").is_err());
        assert_eq!(
            stringify(&value),
            r#"{"a":[1,"two",true,null],"b":{"c":{}}}"#
        );
    }

    #[test]
    fn reads_every_number_as_a_javascript_double() {
        for (text, expected) in [
            (r#"{"a":1.0}"#, r#"{"a":1}"#),
            (r#"{"a":1e2}"#, r#"{"a":100}"#),
            (r#"{"a":1E-7}"#, r#"{"a":1e-7}"#),
            (r#"{"a":-0}"#, r#"{"a":0}"#),
            (r#"{"a":0.5}"#, r#"{"a":0.5}"#),
            (
                r#"[1.5e-7,0.1,-0.30000000000000004]"#,
                r#"[1.5e-7,0.1,-0.30000000000000004]"#,
            ),
            (
                r#"[1695883772318900.2, 9007199254740991.0]"#,
                r#"[1695883772318900.2,9007199254740991]"#,
            ),
            (r#"9007199254740993"#, "9007199254740992"),
            (r#"18446744073709551616"#, "18446744073709552000"),
            (r#"1234567890123456768"#, "1234567890123456800"),
            (
                r#"[1e16,1e20,1e21,1.5e300,1e-6,5e-324]"#,
                r#"[10000000000000000,100000000000000000000,1e+21,1.5e+300,0.000001,5e-324]"#,
            ),
            (r#"8578e-74"#, "8.578e-71"),
        ] {
            assert_eq!(stringify(&parse(text).unwrap()), expected, "{text}");
        }
        let opaque: Opaque = from_str("[9007199254740993, 3]").unwrap();
        assert_eq!(opaque[0], Value::from(9007199254740992.0));
        assert_eq!(as_number(&opaque[1]), Some(3.0));
        assert_eq!(opaque[1].as_u64(), None);
    }

    #[test]
    fn opaque_works_as_a_struct_field() {
        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        struct ToolCall {
            name: String,
            input: Opaque,
        }
        let call: ToolCall = from_str(
            r#"{"name":"write","input":{"count":1.0,"ratio":2.5E-8,"nested":[9007199254740993]}}"#,
        )
        .unwrap();
        assert_eq!(call.name, "write");
        assert_eq!(call.input["ratio"].as_f64(), Some(2.5e-8));
        assert_eq!(
            serde_json::to_string(&call).unwrap(),
            r#"{"name":"write","input":{"count":1,"ratio":2.5e-8,"nested":[9007199254740992]}}"#
        );
        assert_eq!(
            call,
            ToolCall {
                name: "write".to_owned(),
                input: Opaque::parse(r#"{"ratio":2.5e-8,"count":1,"nested":[9007199254740992]}"#)
                    .unwrap(),
            }
        );
        let from_derived: ToolCall = serde_json::from_value(json!({"name": "write", "input": {"count": 1, "ratio": 2.5e-8, "nested": [9007199254740992u64]}})).unwrap();
        assert_eq!(from_derived, call);
        assert_eq!(
            serde_json::to_string_pretty(&call).unwrap(),
            "{\n  \"name\": \"write\",\n  \"input\": {\n    \"count\": 1,\n    \"ratio\": 2.5e-8,\n    \"nested\": [\n      9007199254740992\n    ]\n  }\n}"
        );
    }

    #[test]
    fn a_lone_surrogate_escape_becomes_the_replacement_character() {
        // A JSON string literal that holds the two escapes of a valid pair.
        let pair = |high: u32, low: u32| format!(r#""\u{high:04x}\u{low:04x}""#);
        let replacement = "\u{FFFD}";
        let cases: Vec<(String, &str)> = vec![
            // A high surrogate with no low surrogate after it.
            (r#""\ud800""#.to_owned(), replacement),
            // A low surrogate with no high surrogate before it.
            (r#""x\udc00y""#.to_owned(), "x\u{FFFD}y"),
            // A valid pair stays, in lower and in upper case hex.
            (pair(0xd83d, 0xde00), "\u{1F600}"),
            (pair(0xd83c, 0xdf00), "\u{1F300}"),
            (pair(0x0041, 0x0042), "AB"),
            // An escaped backslash is not the start of an escape.
            (r#""\\ud800""#.to_owned(), "\\ud800"),
            // Two high surrogates, a gap, and an escaped backslash in between.
            (r#""\ud83d\ud800""#.to_owned(), "\u{FFFD}\u{FFFD}"),
            (r#""\ud83d \ude00""#.to_owned(), "\u{FFFD} \u{FFFD}"),
            (r#""\ud83dx""#.to_owned(), "\u{FFFD}x"),
            (r#""\ud83d\\ude00""#.to_owned(), "\u{FFFD}\\ude00"),
            (r#""\udc00\ud83d""#.to_owned(), "\u{FFFD}\u{FFFD}"),
            // Uppercase hex digits.
            (r#""\uD83Dx""#.to_owned(), "\u{FFFD}x"),
        ];
        for (literal, expected) in &cases {
            let document = format!(r#"{{"a":{literal}}}"#);
            assert_eq!(
                parse(&document).unwrap()["a"].as_str(),
                Some(*expected),
                "{document}"
            );
            assert_eq!(
                from_slice::<Opaque>(document.as_bytes()).unwrap()["a"].as_str(),
                Some(*expected)
            );
        }
        // A key is a string too.
        assert_eq!(
            parse(r#"{"\ud800":1}"#).unwrap(),
            json!({ "\u{FFFD}": 1.0 })
        );
        // Outside a string nothing is replaced; the parser reports it.
        assert!(parse(r#"[\ud800]"#).is_err());
        let untouched = replace_lone_surrogates(
            br#"{"a":"b","c":"\\"}"#,
            SurrogateReplacement::Escape(b"\\uFFFD"),
        );
        assert!(matches!(untouched, Cow::Borrowed(_)));
    }

    #[test]
    fn locates_unpaired_escapes_only_in_the_named_top_level_strings() {
        for (input, expected) in [
            (
                r#"{"title":"bad \ud800","content":"genuine \ufffd","ignored":"\ud800"}"#,
                [true, false],
            ),
            (
                r#"{"title":"genuine \ufffd","content":"bad \udc00","\ud800":null}"#,
                [false, true],
            ),
            (
                r#"{"title":"\ud800\u0000","content":"\u0000\udc00"}"#,
                [true, true],
            ),
            (
                r#"{"title":"genuine \ufffd","content":"pair \ud83d\ude80","ignored":{"title":"\ud800"}}"#,
                [false, false],
            ),
            (
                r#"{"title":"\\ud800","content":{"text":"\ud800"}}"#,
                [false, false],
            ),
            (r#"["\ud800"]"#, [false, false]),
        ] {
            let (value, fields) =
                parse_with_unpaired_surrogate_fields(input, ["title", "content"]).unwrap();
            assert_eq!(value, parse(input).unwrap());
            assert_eq!(fields, expected, "{input}");
        }
    }

    #[test]
    fn locates_unpaired_escapes_in_the_last_occurrence_of_a_duplicate_key() {
        let input =
            r#"{"title":"\ud800","\u0074itle":"\ufffd","content":"\ufffd","content":"\udc00"}"#;
        let (value, fields) =
            parse_with_unpaired_surrogate_fields(input, ["title", "content"]).unwrap();
        assert_eq!(value, json!({ "title": "\u{fffd}", "content": "\u{fffd}" }));
        assert_eq!(fields, [false, true]);
        assert!(parse_with_unpaired_surrogate_fields(r#"{"title":"\ud800",}"#, ["title"]).is_err());
    }

    #[test]
    fn orders_array_index_keys_first() {
        let text = r#"{"b":1,"10":2,"a":3,"1":4,"01":5,"x":6}"#;
        assert_eq!(
            stringify(&parse(text).unwrap()),
            r#"{"1":4,"10":2,"b":1,"a":3,"01":5,"x":6}"#
        );
        let text = r#"{"b":1,"a":3,"x":6}"#;
        assert_eq!(stringify(&parse(text).unwrap()), text);
        let text = r#"{"1":4,"10":2,"b":1}"#;
        assert_eq!(stringify(&parse(text).unwrap()), text);
        assert_eq!(
            stringify(&json!({"b": 1, "1": 2, "a": 3, "0": 4})),
            r#"{"0":4,"1":2,"b":1,"a":3}"#
        );
    }
}
