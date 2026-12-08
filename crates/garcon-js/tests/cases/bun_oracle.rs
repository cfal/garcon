//! Readable JavaScript specification vectors and the full seeded oracle streams.

use std::collections::BTreeMap;

use garcon_js::{
    Number, encode_uri_component,
    json::{self, Opaque, contains_unpaired_surrogate_escape},
    math_round, number_to_string, parse_int,
    path::{posix, win32},
    string_to_number, utf16,
};
use serde_json::{Value, json};

fn float(bits: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(bits, 16).unwrap())
}

fn bits(value: f64) -> String {
    format!("{:016x}", value.to_bits())
}

fn numeric_result(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else {
        bits(value)
    }
}

fn text(input: &Value) -> &str {
    input.as_str().unwrap()
}

fn strings(input: &Value) -> Vec<&str> {
    input.as_array().unwrap().iter().map(text).collect()
}

fn json_outcome(result: Result<String, serde_json::Error>) -> Value {
    match result {
        Ok(value) => json!({ "value": value }),
        Err(error) => {
            assert!(error.is_syntax() || error.is_eof(), "{error}");
            json!({ "error": "SyntaxError" })
        }
    }
}

fn native_result(section: &str, input: &Value) -> Value {
    match section {
        "stringToNumber" => json!(numeric_result(string_to_number(text(input)))),
        "numberToString" => json!(number_to_string(float(text(input)))),
        "jsonStringify" => json!(serde_json::to_string(&Number(float(text(input)))).unwrap()),
        "mathRound" => json!(numeric_result(math_round(float(text(input))))),
        "numberClass" => {
            let value = float(text(input));
            json!([
                garcon_js::is_integer(value),
                garcon_js::is_safe_integer(value),
                garcon_js::is_finite_number(value),
            ])
        }
        "parseInt" => {
            let radix = input[1].as_u64().unwrap().try_into().unwrap();
            json!(parse_int(text(&input[0]), radix).map(bits))
        }
        "jsonUnpairedSurrogate" => {
            json!(contains_unpaired_surrogate_escape(text(input).as_bytes()))
        }
        "jsonRoundTrip" => json_outcome(
            json::from_str::<Opaque>(text(input)).and_then(|value| serde_json::to_string(&value)),
        ),
        "jsonReplaceUnpairedValues" => json_outcome(
            json::parse_replacing_unpaired_surrogate_values(
                text(&input[0]),
                input[1].as_bool().unwrap(),
            )
            .map(|value| json::stable_stringify(&value)),
        ),
        "truthy" => json!({ "value": json::is_truthy(&json::parse(text(input)).unwrap()) }),
        "iso" => match garcon_js::to_iso_string(text(input).parse().unwrap()) {
            Ok(value) => json!({ "value": value }),
            Err(error) => {
                json!({ "error": { "name": "RangeError", "message": error.to_string() } })
            }
        },
        "defaultSort" => {
            let mut sorted = strings(input);
            sorted.sort_by(|left, right| utf16::cmp(left, right));
            json!(sorted)
        }
        "encodeURIComponent" => json!({ "value": encode_uri_component(text(input)) }),
        "posixBasename" => json!(posix::basename(text(input))),
        "posixDirname" => json!(posix::dirname(text(input))),
        "posixNormalize" => json!(posix::normalize(text(input))),
        "posixJoin" => json!(posix::join(&strings(input))),
        "posixResolve" => json!(posix::resolve(text(&input[0]), &strings(&input[1]))),
        "posixRelative" => json!(posix::relative(
            text(&input[0]),
            text(&input[1]),
            text(&input[2])
        )),
        "win32Basename" => json!(win32::basename(text(input))),
        "win32Dirname" => json!(win32::dirname(text(input))),
        "win32Normalize" => json!(win32::normalize(text(input))),
        "win32IsAbsolute" => json!(win32::is_absolute(text(input))),
        "win32ParseRoot" => json!(win32::parse_root(text(input))),
        "win32Join" => json!(win32::join(&strings(input))),
        "win32Resolve" => json!(win32::resolve(text(&input[0]), &strings(&input[1]))),
        "win32Relative" => json!(win32::relative(
            text(&input[0]),
            text(&input[1]),
            text(&input[2])
        )),
        _ => panic!("unknown specification section {section}"),
    }
}

fn expected_result(section: &str, expected: Value) -> Value {
    match section {
        "mathRound" => json!(numeric_result(float(text(&expected)))),
        "parseInt" => expected.get("value").cloned().unwrap_or_else(|| {
            assert_eq!(expected["nan"], true);
            Value::Null
        }),
        "jsonRoundTrip" | "jsonReplaceUnpairedValues" if expected.get("error").is_some() => {
            assert_eq!(expected["error"]["name"], "SyntaxError");
            json!({ "error": "SyntaxError" })
        }
        "jsonReplaceUnpairedValues" => {
            let value = json::parse(text(&expected["value"])).unwrap();
            json!({ "value": json::stable_stringify(&value) })
        }
        _ => expected,
    }
}

#[test]
fn readable_spec_vectors() {
    let sections: BTreeMap<String, Vec<(Value, Value)>> =
        json::from_str(include_str!("../fixtures/javascript-spec.json")).unwrap();
    assert_eq!(sections.len(), SEEDED_DIGESTS.len());
    let mut count = 0;
    for (section, rows) in sections {
        assert!(!rows.is_empty(), "{section}");
        count += rows.len();
        for (input, expected) in rows {
            assert_eq!(
                native_result(&section, &input),
                expected_result(&section, expected),
                "{section}({input})",
            );
        }
    }
    assert_eq!(count, 17_474);
}

#[test]
fn recorded_number_rendering() {
    let mut count = 0;
    for line in include_str!("../fixtures/number-to-string.jsonl").lines() {
        let row = json::parse(line).unwrap();
        let input = text(&row["bits"]);
        assert_eq!(number_to_string(float(input)), row["output"], "{input}");
        count += 1;
    }
    assert_eq!(count, 2_290);
}

#[test]
fn full_seeded_oracle_streams() {
    let mut streams = BTreeMap::<String, (usize, Vec<u8>)>::new();
    for generate in GENERATORS {
        let request = generate();
        for (section, inputs) in request.as_object().unwrap() {
            let (count, bytes) = streams.entry(section.to_owned()).or_default();
            for input in inputs.as_array().unwrap() {
                serde_json::to_writer(&mut *bytes, &native_result(section, input)).unwrap();
                bytes.push(b'\n');
                *count += 1;
            }
        }
    }
    assert_eq!(streams.len(), SEEDED_DIGESTS.len());
    for &(section, rows, digest) in SEEDED_DIGESTS {
        let (count, bytes) = &streams[section];
        assert_eq!(*count, rows, "{section}: seeded row count");
        assert_eq!(sha256(bytes), digest, "{section}: {rows} seeded results");
    }
}

// FIPS 180-4, kept test-local to avoid a new crate dependency.
fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = data.to_vec();
    padded.push(0x80);
    padded.resize((padded.len() + 8).next_multiple_of(64) - 8, 0);
    padded.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0_u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let x = w[i - 15];
            let y = w[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (constant, word) in K.into_iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(constant)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            (a, b, c, d, e, f, g, h) = (t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g);
        }
        for (word, sum) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *word = word.wrapping_add(sum);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
    assert_eq!(
        sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
    );
}

// Bun 1.4.3, using the oracle from 8f4a6e48b4. Each section hashes one compact
// JSON result per line, in generator order, after the same outcome projection
// as the readable vectors.
const SEEDED_DIGESTS: &[(&str, usize, &str)] = &[
    (
        "defaultSort",
        2000,
        "b770f64bc1705f8ad67ec10106c077a77e0c17aa9ce479a895e77bf2ab9bcb59",
    ),
    (
        "encodeURIComponent",
        4009,
        "4f924c2050901fbb9f87e2d59fe5f2253aacb1df09524c756287b8fb921722e7",
    ),
    (
        "iso",
        30021,
        "a6d952c702bef8483a4b477013dd2cacad17ff717dfe8650c211e42f334e0c2c",
    ),
    (
        "jsonReplaceUnpairedValues",
        92,
        "2c9389ec7d42824ce097aba437319adc9615bbd0e88024178f7fbded0e036379",
    ),
    (
        "jsonRoundTrip",
        24036,
        "fb2f233b093a7c420f33237f163e3b68e0781b5162dfd97772fc79a24181e668",
    ),
    (
        "jsonStringify",
        60045,
        "1e114421fcb472da959a2c7cdee620c1916ed2df57ab144c222f06880993175b",
    ),
    (
        "jsonUnpairedSurrogate",
        675,
        "365b74351574e823627738a4f7feb0e67852a6ff4cb9c32d5c9257bd14dfd086",
    ),
    (
        "mathRound",
        40044,
        "4b97010fe0ea856bd8f8356a6bd7f529f7deff3b145db8dd180caaed8ff2ac8d",
    ),
    (
        "numberClass",
        40044,
        "db8ec6501408ef1949780be51a1d1b1f56bbee87362ada5a9059542d3581ab2b",
    ),
    (
        "numberToString",
        60045,
        "b18e9e7470acaffc612f8f852882e63c00ec30809a66f903e78134cca246b12a",
    ),
    (
        "parseInt",
        40012,
        "49c4b0adf55310a62e9a8103eb40e6f17dfa5d589d737576340e1d0e5e8a9e46",
    ),
    (
        "posixBasename",
        40045,
        "d947000587488d5fcf0dccb61e2d336318307b03396f5a752c80d7a28b54aacf",
    ),
    (
        "posixDirname",
        40045,
        "6177294e34c313ccac7005987d13d42c221e4022b337c8118161b691a245ea44",
    ),
    (
        "posixJoin",
        13348,
        "aafd97253b65fb5f1a70c4392f13a9b8d5976ddf52aa119d9a558badb7eb4050",
    ),
    (
        "posixNormalize",
        40045,
        "8f848b62f18ee52907b28d14dd13da86289731473eb96d492bbd2852b57de052",
    ),
    (
        "posixRelative",
        20022,
        "ed9294454a7c93449960fb5dc16d81bc4c8e14c2d8239a5d94bec1bb3f7ffab4",
    ),
    (
        "posixResolve",
        13348,
        "d6382450a99b09b72a7d08d6b4210daa1546eb2a15526ff57c0d390a168b524c",
    ),
    (
        "stringToNumber",
        122,
        "3790bff704e98540efed44d621c859ce521c9e50488ebc55322c305feed5d91c",
    ),
    (
        "truthy",
        8024,
        "ec07552a9143695896605057cb2be7f8619ff7eb70b47b14bbe9cc8ee02495d6",
    ),
    (
        "win32Basename",
        25619,
        "1d2c3fff62585b4ea0de3441e65605d8fed6279f3da23376962ada9c8cf5729f",
    ),
    (
        "win32Dirname",
        40045,
        "efb6df963f11337e549f7ec7156c6f4f3b922d9b7316f2c566732433d8117932",
    ),
    (
        "win32IsAbsolute",
        40045,
        "e609e7c11eee3907e4335f98bc1b4aa062264d637afddcc087799e2408a431e2",
    ),
    (
        "win32Join",
        13573,
        "14ab8af96b5981bbedfbd55e454d2f0c52b94460f681232991442cd65ca58d1a",
    ),
    (
        "win32Normalize",
        40045,
        "fd158b2eb4257d947d0be768d200498b40b97c606d7665ae36ef7ba173955297",
    ),
    (
        "win32ParseRoot",
        40045,
        "e071cf520bfdfe9b3ea446c190f17454a38eab6d348421fd8e65c145c77d2e11",
    ),
    (
        "win32Relative",
        16710,
        "55bebd7d0dbbc39d1e51f13d3f0f5e993a4ca7ab4a91b778d2cd0bc362b29702",
    ),
    (
        "win32Resolve",
        14358,
        "db306c88a7775a1b59fa034b0bec17eae8f92d6ab68bfa4b5fb9334b40b0c6cf",
    ),
];

// The former differential harness used the checkout as its cwd. A fixed,
// nested Unix path keeps the same lexical coverage without baking in its location.
const LEXICAL_CWD: &str = "/tmp/garcon-w4-bun-cwd/workspace/fixture/posix/generated/cases";

const GENERATORS: [fn() -> Value; 15] = [
    string_number_inputs,
    surrogate_inputs,
    surrogate_replacement_inputs,
    number_inputs,
    rounding_inputs,
    parse_int_inputs,
    posix_inputs,
    win32_inputs,
    json_inputs,
    date_and_sort_inputs,
    windows_storage_inputs,
    windows_generated_inputs,
    number_class_inputs,
    truthy_inputs,
    uri_inputs,
];

/// A deterministic xorshift64* generator, so a failing run can be repeated.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// Values the number formatter must get right: boundaries of the notation
/// forms, the extremes of the type, and decimal fractions with long digits.
fn sample_doubles(rng: &mut Rng, count: usize) -> Vec<f64> {
    let mut values: Vec<f64> = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        0.1,
        0.1 + 0.2,
        1.0 / 3.0,
        100.0 / 3.0,
        1e-6,
        1e-7,
        123e-20,
        1e15,
        1e16,
        1e17,
        1e20,
        1.5e20,
        123_456_789_012_345_670_000.0,
        1e21,
        1.5e21,
        1e22,
        1e23,
        1.5e300,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        9_007_199_254_740_991.0,
        9_007_199_254_740_992.0,
        9_007_199_254_740_993.0,
        9_007_199_254_740_995.0,
        18_446_744_073_709_551_616.0,
        0.499_999_999_999_999_94,
        4.35,
        8.345,
        1.005,
        0.615,
        10.075,
        5e-324,
        2.225_073_858_507_201_4e-308,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        123.456,
        6.022_140_76e23,
        1.660_539_066_6e-27,
    ];
    for _ in 0..count / 3 {
        values.push(f64::from_bits(rng.next()));
    }
    for _ in 0..count / 3 {
        // A decimal fraction with up to 25 significant digits.
        let digits = 1 + rng.below(25);
        let mut text: String = (0..digits)
            .map(|_| char::from(b'0' + rng.below(10) as u8))
            .collect();
        let negative = rng.below(2) == 0;
        if negative {
            text.insert(0, '-');
        }
        let point = rng.below(digits + 1);
        text.insert(point + usize::from(negative), '.');
        values.push(text.parse().unwrap());
    }
    for _ in 0..count / 3 {
        // A power of ten with a short mantissa.
        let mantissa = 1.0 + rng.below(100_000) as f64 / 100_000.0;
        let exponent = rng.below(620) as i32 - 310;
        values.push(mantissa * 10f64.powi(exponent));
    }
    values
}

/// Path strings over the characters that drive the lexical rules.
fn sample_paths(rng: &mut Rng, count: usize) -> Vec<String> {
    let tokens: Vec<&str> = vec![
        "/",
        "//",
        "///",
        "a",
        "b",
        "ab",
        ".a",
        "a.b",
        ".",
        "..",
        "...",
        "",
        " ",
        "\\",
        "C:",
        "C:/",
        "D:\\",
        "//host",
        "/share",
        "a/",
        "/a",
        "../",
        "./",
        "/../",
        "x//",
        "\u{e9}",
        "\u{1F600}",
    ];
    let mut paths: Vec<String> = [
        "",
        "/",
        "//",
        "///",
        "/a",
        "//a",
        "//a/",
        "//a/b",
        "//a/b/",
        "//a/b/c",
        "///a/b",
        "/a/",
        "a/",
        "a//",
        "a//b",
        "a//b//",
        "a//b//c",
        "a/..",
        "a/b/c/../../..",
        "../../..",
        "a/...",
        "a/....",
        "a/..b",
        "..a",
        "./",
        "../",
        ".",
        "..",
        "/..",
        "/../..",
        "/a/../..",
        "C:",
        "C:/",
        "C://",
        "C:a",
        "C:/a",
        "C:\\a",
        "\\\\",
        "\\\\a",
        "\\\\a\\",
        "\\\\a\\b",
        "\\\\a\\b\\c",
        "//a//b//c",
        "//a//b//c/",
        "C:/a/../../b",
    ]
    .iter()
    .map(|path| (*path).to_owned())
    .collect();
    for _ in 0..count {
        let parts = 1 + rng.below(9);
        let mut path = String::new();
        for _ in 0..parts {
            path.push_str(rng.pick(&tokens));
        }
        paths.push(path);
    }
    paths
}

/// A JSON number text in one of the forms a producer may write.
fn random_number_text(rng: &mut Rng) -> String {
    let digits = 1 + rng.below(24);
    let mut number: String = (0..digits)
        .map(|_| char::from(b'0' + rng.below(10) as u8))
        .collect();
    let negative = rng.below(2) == 0;
    if negative {
        number.insert(0, '-');
    }
    if rng.below(3) != 0 {
        let point = rng.below(digits + 1);
        number.insert(point + usize::from(negative), '.');
    }
    if rng.below(3) != 0 {
        let exponent = rng.below(420) as i64 - 210;
        number.push(if rng.below(2) == 0 { 'e' } else { 'E' });
        number.push_str(&exponent.to_string());
    }
    number
}

/// A JSON number text without a leading zero, in one of the forms a producer
/// may write.
fn random_json_number(rng: &mut Rng) -> String {
    let digits = 1 + rng.below(24);
    let mut number: String = std::iter::once(char::from(b'1' + rng.below(9) as u8))
        .chain((1..digits).map(|_| char::from(b'0' + rng.below(10) as u8)))
        .collect();
    if rng.below(2) == 0 {
        number.insert(0, '-');
    }
    if rng.below(3) != 0 {
        number.push('.');
        number.push(char::from(b'0' + rng.below(10) as u8));
    }
    if rng.below(3) != 0 {
        let exponent = rng.below(420) as i64 - 210;
        number.push('e');
        number.push_str(&exponent.to_string());
    }
    number
}

fn string_number_inputs() -> Value {
    let mut inputs = [
        "",
        "  ﻿ ",
        "42",
        " 4.5 ",
        "+1.",
        ".5",
        "1e2",
        "1E-2",
        "0x10",
        "0XfF",
        "0b11",
        "0O17",
        "Infinity",
        "-Infinity",
        "1e400",
        "-0",
        "9007199254740993",
        "abc",
        "12px",
        "0b12",
        "1_000",
        "1 2",
        "1e",
        "e5",
        ".",
        "-.",
        "+0x1",
        "-0b1",
        "inf",
        "Infinityx",
        "൦",
        "--1",
        "++1",
        "-+1",
        "0x",
        "NaN",
        "nan",
        "infinity",
        "-5",
        "+5",
        "0B11",
        "0o17",
        "0b",
        "0o",
        "0o8",
        "0x0_1",
        "0o1_2",
        "0b1_0",
        "0x 1",
        "0b-1",
        " -0x1",
        "+0o3",
        "010",
        "0.",
        "+.5",
        "-.5",
        "0.0",
        "-0.0e+1",
        "+0",
        " +Infinity ",
        " -Infinity ",
        "+",
        "-",
        "−1",
        "٠",
        "1,000",
        "1 000",
        "3\0",
        "1e+02",
        "1e-+2",
        "1.e+2",
        "2.2250738585072014e-308",
        "1e-324",
        "-1e-324",
        "5e-324",
        "-5e-324",
        "1.7976931348623157e308",
        "1.7976931348623159e308",
        "0x20000000000001",
        "0x20000000000003",
        "0x20000000000009",
        "0x10000000000000801",
        "0o400000000000000003",
        "0b100000000000000000000000000000000000000000000000000011",
    ]
    .map(str::to_owned)
    .to_vec();
    for character in [
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{200a}',
        '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}', '\u{85}',
        '\u{180e}', '\u{200b}',
    ] {
        inputs.push(character.to_string());
        inputs.push(format!("{character}+1{character}"));
    }
    json!({"stringToNumber": inputs})
}

fn surrogate_inputs() -> Value {
    let fragments = [
        "",
        "plain",
        r"\\",
        r#"\""#,
        r"\\uD800",
        r"\uD800",
        r"\udbff",
        r"\udc00",
        r"\uDFFF",
        r"\uFFFD",
        r"\u0041",
        r"\n",
        r"\uD83D\uDE80",
        "\u{fffd}",
        "\u{1f680}",
    ];
    let mut inputs = Vec::new();
    for left in fragments {
        for right in fragments {
            inputs.push(format!(r#""{left}{right}""#));
            inputs.push(format!(r#"{{"outer":[{{"{left}{right}":null}},3]}}"#));
            inputs.push(format!(r#"[null,{{"first":"{left}","second":"{right}"}}]"#));
        }
    }
    json!({"jsonUnpairedSurrogate": inputs})
}

fn surrogate_replacement_inputs() -> Value {
    let literals = [
        r#""\ud800""#,
        r#""x\udc00\ud800y""#,
        r#""\ufffd""#,
        r#""\ud83d\ude80""#,
        r#""\\ud800""#,
        r#""\u0061\"b\n""#,
    ];
    let mut texts = vec![
        r#"{"\ud800" : "\ud800", "__proto__":{"value":"\ud800"}}"#.to_owned(),
        r#"{"z":[1.0,9007199254740993,"\ud800"],"2":null,"1":"\udc00"}"#.to_owned(),
        r#""\ud800\q""#.to_owned(),
        r#""\q\ud800""#.to_owned(),
        r#""\ud800\u00ZZ""#.to_owned(),
        r#""\ud800"#.to_owned(),
        "[\"\\ud800\u{0000}\"]".to_owned(),
        r#"["\ud800",]"#.to_owned(),
        r#"{"\ud800":"\ud800""#.to_owned(),
        r#"["\ud800"true]"#.to_owned(),
    ];
    for first in literals {
        for last in literals {
            texts.push(format!(
                r#"{{"input":{first},"unchanged":"\ufffd","\u0069nput":{{"title":{first},"\u0074itle":{last},"labels":[{first},{{"assignee":{{"ownerKey":{last}}}}}]}},"patch":{{"x":{last}}},"patch":{first}}}"#
            ));
        }
    }
    let inputs: Vec<_> = texts
        .iter()
        .flat_map(|text| [(text, true), (text, false)])
        .collect();
    json!({ "jsonReplaceUnpairedValues": inputs })
}

fn number_inputs() -> Value {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let values = sample_doubles(&mut rng, 60_000);
    let bits: Vec<String> = values.iter().map(|value| bits(*value)).collect();
    json!({ "numberToString": bits, "jsonStringify": bits })
}

fn rounding_inputs() -> Value {
    let mut rng = Rng(0xA076_1D64_78BD_642F);
    let values = sample_doubles(&mut rng, 40_000);
    let bits: Vec<String> = values.iter().map(|value| bits(*value)).collect();
    json!({ "mathRound": bits })
}

fn parse_int_inputs() -> Value {
    let mut rng = Rng(0xE703_7ED1_A0B4_28DB);
    let alphabet: Vec<char> =
        "0123456789abcdefxABCDEFX+- .z\u{00a0}\u{feff}\u{3000}\u{2028}\u{0085}\u{200b}\u{0661}\u{00bd}"
            .chars()
            .collect();
    let mut cases: Vec<(String, u32)> = vec![
        ("  0x1f".into(), 0),
        ("0x10".into(), 16),
        ("-0x10".into(), 0),
        ("0x".into(), 0),
        ("-0".into(), 10),
        ("+0x10".into(), 0),
        ("0b101".into(), 0),
        ("1".repeat(400), 10),
        ("9".repeat(30), 10),
        ("1".repeat(310), 10),
        ("-99999999999999999999".into(), 10),
        (
            "77777777777777777777777777777777777777777777777770".into(),
            8,
        ),
    ];
    let radices = [0, 0, 2, 8, 10, 10, 16, 36, 1, 37];
    for _ in 0..30_000 {
        let length = rng.below(34);
        let text: String = (0..length).map(|_| *rng.pick(&alphabet)).collect();
        cases.push((text, *rng.pick(&radices)));
    }
    for _ in 0..10_000 {
        // Long digit runs, which need rounding to a double.
        let length = 1 + rng.below(330);
        let radix = *rng.pick(&[2, 8, 10, 16, 36]);
        let digits: &[char] = match radix {
            2 => &['0', '1'],
            8 => &['0', '1', '2', '3', '4', '5', '6', '7'],
            16 => &['0', '1', '9', 'a', 'f', 'F'],
            36 => &['0', '5', 'z', 'Z', 'a'],
            _ => &['0', '1', '5', '9'],
        };
        let mut text: String = (0..length).map(|_| *rng.pick(digits)).collect();
        if rng.below(2) == 0 {
            text.insert(0, *rng.pick(&['+', '-']));
        }
        cases.push((text, radix));
    }
    json!({ "parseInt": cases })
}

fn posix_inputs() -> Value {
    let mut rng = Rng(0x94D0_49BB_1331_11EB);
    let paths = sample_paths(&mut rng, 40_000);
    let joins: Vec<Vec<String>> = paths
        .as_chunks::<3>()
        .0
        .iter()
        .map(|chunk| chunk.to_vec())
        .collect();
    let cwd = LEXICAL_CWD;
    let resolves: Vec<(String, Vec<String>)> = joins
        .iter()
        .map(|parts| (cwd.to_owned(), parts.clone()))
        .collect();
    let relatives: Vec<(String, String, String)> = paths
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (cwd.to_owned(), pair[0].clone(), pair[1].clone()))
        .collect();
    json!({
        "posixNormalize": paths, "posixDirname": paths, "posixBasename": paths,
        "posixJoin": joins, "posixResolve": resolves, "posixRelative": relatives,
    })
}

fn win32_inputs() -> Value {
    let mut rng = Rng(0x5851_F42D_4C95_7F2D);
    let paths = sample_paths(&mut rng, 40_000);
    json!({
        "win32IsAbsolute": paths, "win32Normalize": paths,
        "win32Dirname": paths, "win32ParseRoot": paths,
    })
}

fn json_inputs() -> Value {
    let mut rng = Rng(0x1405_7B7E_F767_814F);
    let keys = [
        "1",
        "10",
        "2",
        "01",
        "x",
        "b",
        "4294967294",
        "4294967295",
        "0",
        "-1",
        "1.5",
        "a",
        "9007199254740990",
    ];
    let mut texts: Vec<String> = Vec::new();
    for _ in 0..12_000 {
        let members = 1 + rng.below(7);
        let mut members_text: Vec<String> = Vec::new();
        for _ in 0..members {
            let key = rng.pick(&keys);
            let number = random_number_text(&mut rng);
            members_text.push(match rng.below(7) {
                0 => format!("\"{key}\":{number}"),
                1 => format!("\"{key}\":\"{}\"", rng.pick(&keys)),
                2 => format!("\"{key}\":{}", rng.below(2) == 0),
                3 => format!("\"{key}\":null"),
                4 => format!("\"{key}\":[{number},\"s\"]"),
                5 => format!("\"{key}\":{{\"9\":{number},\"z\":{{}}}}"),
                _ => format!("\"{key}\":{{}}"),
            });
        }
        texts.push(format!("{{{}}}", members_text.join(",")));
        let numbers = (0..1 + rng.below(5))
            .map(|_| random_number_text(&mut rng))
            .collect::<Vec<_>>();
        texts.push(format!("[{}]", numbers.join(",")));
    }
    // Numbers at and beyond the limits of the notations JavaScript chooses.
    for number in [
        "1.0",
        "1E2",
        "3.0e0",
        "-0",
        "0.5",
        "1e15",
        "1e16",
        "1e17",
        "1e18",
        "1e19",
        "1e20",
        "9999999999999999",
        "9007199254740991",
        "9007199254740992",
        "9007199254740993",
        "18446744073709551615",
        "18446744073709551616",
        "99999999999999999999",
        "1234567890123456768",
        "1234567890123456800",
        "999999999999999999999",
        "1e21",
        "1.5e21",
        "1e22",
        "1.7976931348623157e308",
        "1e-6",
        "1e-7",
        "5e-324",
        "1695883772318900.2",
        "8578e-74",
        "2.6534099E-127",
        "286687.77204225e-205",
    ] {
        texts.push(format!("[{number}]"));
    }
    texts.extend([
        "{\"b\":1,\"10\":2,\"a\":3,\"1\":4,\"01\":5,\"x\":6}".to_owned(),
        "{\"a\":1,\"b\":2,\"a\":3}".to_owned(),
        "\"\\u2028\\t\\u001f\\\"\\\\\\/é😀\"".to_owned(),
        "[1,2.5,true,false,null,\"s\",{\"z\":{},\"a\":[]}]".to_owned(),
    ]);
    // Every sample is within the `f64` range: a number beyond it is a known
    // difference, where the original reads an infinity and prints `null`.
    json!({ "jsonRoundTrip": texts })
}

fn date_and_sort_inputs() -> Value {
    let mut rng = Rng(0x27BB_2EE6_87B9_B2D1);
    let mut milliseconds: Vec<i64> = vec![
        0,
        -1,
        1,
        1_000_000_000_123,
        -1_000_000_000_001,
        951_782_400_000,
        1_709_164_800_000,
        253_402_300_799_999,
        253_402_300_800_000,
        -62_198_755_200_000,
        -62_198_755_200_001,
        -62_198_755_136_000,
        8_640_000_000_000_000,
        -8_640_000_000_000_000,
        8_640_000_000_000_001,
        -8_640_000_000_000_001,
        86_399_999,
        86_400_000,
        -86_400_000,
        31_536_000_000,
        1_000,
    ];
    for _ in 0..30_000 {
        let magnitude = rng.next() % 9_000_000_000_000_000;
        milliseconds.push(if rng.below(2) == 0 {
            magnitude as i64
        } else {
            -(magnitude as i64)
        });
    }
    let encoded: Vec<String> = milliseconds.iter().map(i64::to_string).collect();
    let alphabet: Vec<char> =
        "abAB\\~\u{e9}\u{ff5e}\u{1f600}\u{e000}\u{5c}\u{10000}\u{d7ff}0\u{3000}"
            .chars()
            .collect();
    let mut groups: Vec<Vec<String>> = Vec::new();
    for _ in 0..2_000 {
        let length = 2 + rng.below(12);
        groups.push(
            (0..length)
                .map(|_| (*rng.pick(&alphabet)).to_string())
                .collect(),
        );
    }
    json!({ "iso": encoded, "defaultSort": groups })
}

fn windows_storage_inputs() -> Value {
    let basenames = [
        r"C:\workspace\state.json",
        "c:",
        r"\\server\share",
        r"\root\",
        "file.json",
        "",
    ];
    let joins: &[&[&str]] = &[
        &[r"C:\workspace", ".state.json.42.tmp"],
        &[r"\\server\share", "..", "outside"],
        &["//server", "share", "file"],
        &["//", "server", "share"],
        &["", "", ""],
    ];
    let resolve: &[(&str, &[&str])] = &[
        (r"C:\workspace", &[r"..\documents", "file.json"]),
        (r"C:\workspace", &[r"\outside\name"]),
        (r"C:\workspace", &[r"c:inside\..\file"]),
        (r"C:\workspace", &[r"D:\root", r"\subfolder"]),
        (r"\\server\share\workspace", &[r"..\a"]),
        (LEXICAL_CWD, &[r"d:elsewhere"]),
    ];
    let relative = [
        (r"C:\workspace", r"C:\workspace", r"c:\WORKSPACE\inside"),
        (r"C:\workspace", r"C:\workspace", r"C:\outside"),
        (r"C:\workspace", r"C:\workspace", r"D:\outside"),
        (
            r"\\server\share",
            r"\\server\share\a\b",
            r"\\SERVER\share\a\c",
        ),
        (r"\\server\share", r"\\server\share\a", r"\\server\other\a"),
        (r"C:\workspace", r"C:\", r"C:\workspace"),
    ];
    json!({
        "win32Basename": basenames, "win32Join": joins,
        "win32Resolve": resolve, "win32Relative": relative
    })
}

fn windows_generated_inputs() -> Value {
    let mut rng = Rng(0x08a3_75b1_4f87_fead);
    let mut basenames = sample_paths(&mut rng, 12_000);
    let letters = [
        "a", "A", "\u{c4}", "\u{e4}", "\u{130}", "i", "\u{df}", "\u{1e9e}", "\u{3a3}", "\u{3c3}",
        "\u{3c2}", "\u{212a}", "K", "k",
    ];
    let separators = ["/", "\\", "/\\", "\\/"];
    let mut relative = Vec::new();
    let mut joins = Vec::new();
    let mut resolves = Vec::new();

    for a in letters {
        for b in letters {
            for sep in separators {
                let drive_root = format!("C:{sep}{a}");
                let drive_target = format!("c:{sep}{b}");
                let unc_root = format!("//{a}{sep}share");
                let unc_target = format!("\\\\{b}{sep}SHARE");
                for (from, to) in [(&drive_root, &drive_target), (&unc_root, &unc_target)] {
                    relative.push((from.clone(), to.clone()));
                    relative.push((from.clone(), format!("{to}{sep}child")));
                    relative.push((format!("{from}{sep}old"), format!("{to}{sep}new")));
                    joins.push(vec![
                        from.clone(),
                        format!("{b}{sep}."),
                        String::from(".."),
                        to.clone(),
                    ]);
                    resolves.push((
                        from.clone(),
                        vec![
                            String::from("branch"),
                            to.clone(),
                            format!("{sep}root"),
                            a.to_owned(),
                        ],
                    ));
                    basenames.push(format!("{from}{sep}{b}{sep}"));
                }
                resolves.push((
                    drive_root,
                    vec![format!("c:{b}"), a.to_owned(), String::from("..")],
                ));
            }
        }
    }
    for _ in 0..12_000 {
        let a = rng.pick(&letters);
        let b = rng.pick(&letters);
        let sep = rng.pick(&separators);
        let c = rng.pick(&letters);
        let root = match rng.below(4) {
            0 => format!("C:{sep}{a}"),
            1 => format!("d:{sep}{a}"),
            2 => format!("//{a}{sep}share"),
            _ => format!("\\\\host\\{a}"),
        };
        let target = match rng.below(4) {
            0 => format!("c:{sep}{b}{sep}{c}"),
            1 => format!("D:{sep}{b}"),
            2 => format!("\\\\{b}{sep}share{sep}{c}"),
            _ => format!("//HOST/{b}"),
        };
        let path = format!("{a}{sep}..{sep}{b}{sep}{c}");
        basenames.push(format!("{root}{sep}{path}{sep}"));
        relative.push((format!("{root}{sep}{c}"), target));
        resolves.push((
            root.clone(),
            vec![path.clone(), format!("{sep}{b}{sep}.."), a.to_string()],
        ));
        joins.push(vec![root, path, format!("{sep}{c}"), String::from("..")]);
    }

    let cwd = r"C:\synthetic\base";
    let relative: Vec<_> = relative.into_iter().map(|(a, b)| (cwd, a, b)).collect();
    json!({
        "win32Basename": basenames, "win32Join": joins,
        "win32Resolve": resolves, "win32Relative": relative,
    })
}

fn number_class_inputs() -> Value {
    let mut rng = Rng(0x5DEE_CE66_D1CE_5E1D);
    let values = sample_doubles(&mut rng, 40_000);
    let bits: Vec<String> = values.iter().map(|value| bits(*value)).collect();
    json!({ "numberClass": bits })
}

fn truthy_inputs() -> Value {
    let mut rng = Rng(0x25A1_9E3C_7D40_B6F8);
    let mut texts: Vec<String> = [
        "null",
        "false",
        "true",
        "0",
        "-0",
        "0.0",
        "5e-324",
        "1e308",
        "-1",
        "0.1",
        "18446744073709551616",
        "9007199254740993",
        "\"\"",
        "\"0\"",
        "\"-0\"",
        "\"false\"",
        "\" \"",
        "\"NaN\"",
        "[]",
        "{}",
        "[0]",
        "[null]",
        "{\"a\":null}",
        "{\"a\":0}",
    ]
    .map(str::to_owned)
    .to_vec();
    for _ in 0..8_000 {
        let number = random_json_number(&mut rng);
        texts.push(match rng.below(10) {
            0 => number,
            1 => format!("\"{number}\""),
            2 => format!("[{number}]"),
            3 => format!("{{\"a\":{number}}}"),
            4 => ["true", "false"][rng.below(2)].to_owned(),
            5 => "null".to_owned(),
            6 => format!("\"{}\"", ["", "0", " ", "false", "x"][rng.below(5)]),
            7 => "[]".to_owned(),
            8 => "{}".to_owned(),
            _ => format!("[{number},{}]", random_json_number(&mut rng)),
        });
    }
    json!({ "truthy": texts })
}

fn uri_inputs() -> Value {
    let mut rng = Rng(0x77C4_9B2E_1F0A_3D58);
    let mut texts: Vec<String> = [
        "",
        "ABCXYZabcxyz0123456789",
        "-_.!~*'()",
        "a=b&c/d",
        "你好, мир",
        "x\u{1}y\u{7f}",
        "line\nbreak\ttab \"quote\" 'apos'",
        "%20%2F",
        "\u{fffd}\u{10000}\u{d7ff}\u{e000}\u{10ffff}",
    ]
    .map(str::to_owned)
    .to_vec();
    let alphabet: Vec<char> = (0..128)
        .filter_map(char::from_u32)
        .chain(['é', '中', '😀', '\u{7f}'])
        .collect();
    for _ in 0..4_000 {
        texts.push((0..rng.below(12)).map(|_| *rng.pick(&alphabet)).collect());
    }
    json!({ "encodeURIComponent": texts })
}
