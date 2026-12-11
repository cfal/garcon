use std::fmt;

use garcon_contract::request_json::RequestJson;
use serde::Deserialize;
use serde::de::{EnumAccess, IgnoredAny, MapAccess, SeqAccess};

use super::*;

struct Record;

impl<'de> Visitor<'de> for Record {
    type Value = &'static str;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("anything")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<&'static str, E> {
        Ok("bool")
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<&'static str, E> {
        Ok("i64")
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<&'static str, E> {
        Ok("u64")
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<&'static str, E> {
        Ok("f64")
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<&'static str, E> {
        Ok("str")
    }

    fn visit_unit<E: de::Error>(self) -> Result<&'static str, E> {
        Ok("unit")
    }

    fn visit_none<E: de::Error>(self) -> Result<&'static str, E> {
        Ok("none")
    }

    fn visit_some<D: Deserializer<'de>>(self, _: D) -> Result<&'static str, D::Error> {
        Ok("some")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, _: D) -> Result<&'static str, D::Error> {
        Ok("newtype")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<&'static str, A::Error> {
        while items.next_element::<IgnoredAny>()?.is_some() {}
        Ok("seq")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<&'static str, A::Error> {
        while entries.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok("map")
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<&'static str, A::Error> {
        data.variant::<IgnoredAny>()?;
        Ok("enum")
    }
}

type EntryPoint = fn(&Value) -> Result<&'static str, RequestError>;

#[test]
fn every_entry_point_hands_out_exactly_the_json_kinds_in_its_row() {
    let Value::Array(kinds) =
        garcon_js::json::parse(r#"[null,true,-1,1.5,"a",[1],{"a":1}]"#).unwrap()
    else {
        panic!("the kinds are an array");
    };
    let none = [None; 7];
    let integer = [None, None, Some("i64"), Some("f64"), None, None, None];
    let number = [None, None, Some("f64"), Some("f64"), None, None, None];
    let string = [None, None, None, None, Some("str"), None, None];
    let null = [Some("unit"), None, None, None, None, None, None];
    let array = [None, None, None, None, None, Some("seq"), None];
    let object = [None, None, None, None, None, None, Some("map")];
    let rows: [(&str, EntryPoint, [Option<&str>; 7]); 31] = [
        (
            "any",
            |v| RequestValue::root(v).deserialize_any(Record),
            none,
        ),
        (
            "bool",
            |v| RequestValue::root(v).deserialize_bool(Record),
            [None, Some("bool"), None, None, None, None, None],
        ),
        (
            "i8",
            |v| RequestValue::root(v).deserialize_i8(Record),
            integer,
        ),
        (
            "i16",
            |v| RequestValue::root(v).deserialize_i16(Record),
            integer,
        ),
        (
            "i32",
            |v| RequestValue::root(v).deserialize_i32(Record),
            integer,
        ),
        (
            "i64",
            |v| RequestValue::root(v).deserialize_i64(Record),
            integer,
        ),
        (
            "i128",
            |v| RequestValue::root(v).deserialize_i128(Record),
            integer,
        ),
        (
            "u8",
            |v| RequestValue::root(v).deserialize_u8(Record),
            integer,
        ),
        (
            "u16",
            |v| RequestValue::root(v).deserialize_u16(Record),
            integer,
        ),
        (
            "u32",
            |v| RequestValue::root(v).deserialize_u32(Record),
            integer,
        ),
        (
            "u64",
            |v| RequestValue::root(v).deserialize_u64(Record),
            integer,
        ),
        (
            "u128",
            |v| RequestValue::root(v).deserialize_u128(Record),
            integer,
        ),
        (
            "f32",
            |v| RequestValue::root(v).deserialize_f32(Record),
            number,
        ),
        (
            "f64",
            |v| RequestValue::root(v).deserialize_f64(Record),
            number,
        ),
        (
            "char",
            |v| RequestValue::root(v).deserialize_char(Record),
            string,
        ),
        (
            "str",
            |v| RequestValue::root(v).deserialize_str(Record),
            string,
        ),
        (
            "string",
            |v| RequestValue::root(v).deserialize_string(Record),
            string,
        ),
        (
            "bytes",
            |v| RequestValue::root(v).deserialize_bytes(Record),
            string,
        ),
        (
            "byte_buf",
            |v| RequestValue::root(v).deserialize_byte_buf(Record),
            string,
        ),
        (
            "identifier",
            |v| RequestValue::root(v).deserialize_identifier(Record),
            string,
        ),
        (
            "unit",
            |v| RequestValue::root(v).deserialize_unit(Record),
            null,
        ),
        (
            "unit_struct",
            |v| RequestValue::root(v).deserialize_unit_struct("U", Record),
            null,
        ),
        (
            "option",
            |v| RequestValue::root(v).deserialize_option(Record),
            [
                Some("none"),
                Some("some"),
                Some("some"),
                Some("some"),
                Some("some"),
                Some("some"),
                Some("some"),
            ],
        ),
        (
            "newtype_struct",
            |v| RequestValue::root(v).deserialize_newtype_struct("N", Record),
            [Some("newtype"); 7],
        ),
        (
            "seq",
            |v| RequestValue::root(v).deserialize_seq(Record),
            array,
        ),
        (
            "tuple",
            |v| RequestValue::root(v).deserialize_tuple(1, Record),
            array,
        ),
        (
            "tuple_struct",
            |v| RequestValue::root(v).deserialize_tuple_struct("T", 1, Record),
            array,
        ),
        (
            "map",
            |v| RequestValue::root(v).deserialize_map(Record),
            object,
        ),
        (
            "struct",
            |v| RequestValue::root(v).deserialize_struct("S", &["a"], Record),
            object,
        ),
        (
            "enum",
            |v| RequestValue::root(v).deserialize_enum("E", &["a"], Record),
            [None, None, None, None, Some("enum"), None, Some("enum")],
        ),
        (
            "ignored_any",
            |v| RequestValue::root(v).deserialize_ignored_any(Record),
            [Some("unit"); 7],
        ),
    ];
    let mut listed: Vec<&str> = rows.iter().map(|(name, _, _)| *name).collect();
    listed.extend(["is_human_readable", "__deserialize_content_v1"]);
    listed.sort_unstable();
    let mut methods = DESERIALIZER_METHODS.to_vec();
    methods.sort_unstable();
    assert_eq!(listed, methods);
    assert!(RequestValue::root(&Value::Null).is_human_readable());
    for (name, entry_point, expected) in rows {
        for (kind, expected) in kinds.iter().zip(expected) {
            let handed = entry_point(kind).ok();
            assert_eq!(handed, expected, "{name} given {kind}");
        }
    }
    for kind in &kinds {
        let raw = RequestJson::deserialize(RequestValue::root(kind)).unwrap();
        assert_eq!(raw.as_value(), kind);
    }
}

const SERDE_CORE_VERSION: &str = "1.0.230";

const DESERIALIZER_METHODS: [&str; 33] = [
    "any",
    "bool",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "f32",
    "f64",
    "char",
    "str",
    "string",
    "bytes",
    "byte_buf",
    "option",
    "unit",
    "unit_struct",
    "newtype_struct",
    "seq",
    "tuple",
    "tuple_struct",
    "map",
    "struct",
    "enum",
    "identifier",
    "ignored_any",
    "is_human_readable",
    "__deserialize_content_v1",
];

#[test]
fn the_method_list_is_the_locked_serde_core_deserializer() {
    let lock = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
    )
    .unwrap();
    let locked = lock
        .split("[[package]]")
        .find(|package| package.contains("name = \"serde_core\""))
        .and_then(|package| {
            package
                .lines()
                .find_map(|line| line.strip_prefix("version = \""))
                .map(|version| version.trim_end_matches('"'))
        });
    assert_eq!(
        locked,
        Some(SERDE_CORE_VERSION),
        "re-list DESERIALIZER_METHODS from the Deserializer trait of the locked serde_core"
    );
}

#[test]
fn the_reader_defines_every_method_but_the_private_content_hook() {
    let source = include_str!("../request_value.rs");
    let implementation = &source[source
        .find("impl<'de, 'p> Deserializer<'de> for RequestValue<'de, 'p>")
        .unwrap()..];
    let implementation = &implementation[..implementation.find("\n}\n").unwrap()];
    for method in DESERIALIZER_METHODS {
        let name = match method {
            "__deserialize_content_v1" => continue,
            "is_human_readable" => method.to_owned(),
            method => format!("deserialize_{method}"),
        };
        assert!(
            implementation.contains(&format!("fn {name}<"))
                || implementation.contains(&format!("fn {name}("))
                || implementation.contains(&format!("{name} =>")),
            "{name} is left to its default"
        );
    }
}

#[test]
fn the_private_content_hook_reaches_the_refusing_deserialize_any() {
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    #[expect(dead_code, reason = "only the refusal is read")]
    enum Buffered {
        Flag(bool),
    }

    assert!(
        Buffered::deserialize(RequestValue::root(&Value::Bool(true)))
            .unwrap_err()
            .is_unsupported_shape()
    );
}
