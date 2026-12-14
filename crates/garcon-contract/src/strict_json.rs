use std::fmt;

use crate::request_json::REQUEST_JSON_TOKEN;
use garcon_js::is_safe_integer;
use serde::de::Error as _;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, Expected, MapAccess,
    SeqAccess, Unexpected, VariantAccess, Visitor, value::BorrowedStrDeserializer,
};
use serde::forward_to_deserialize_any;
use serde_json::Value;

#[derive(Debug)]
pub struct StrictJsonError {
    message: String,
    path: Option<String>,
    unsupported_shape: bool,
}

impl StrictJsonError {
    fn new(message: String) -> Self {
        Self {
            message,
            path: None,
            unsupported_shape: false,
        }
    }

    fn unsupported_shape() -> Self {
        Self {
            unsupported_shape: true,
            ..Self::new("the request type reads this value as self-describing JSON".to_owned())
        }
    }

    pub fn is_unsupported_shape(&self) -> bool {
        self.unsupported_shape
    }

    fn within(mut self, path: &Path<'_>) -> Self {
        if self.path.is_none() {
            self.path = Some(path.to_string());
        }
        self
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref().filter(|path| !path.is_empty())
    }
}

impl fmt::Display for StrictJsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StrictJsonError {}

impl de::Error for StrictJsonError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }

    fn invalid_type(unexpected: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::new(format!(
            "invalid type: {}, expected {expected}",
            kind(&unexpected)
        ))
    }

    fn invalid_value(unexpected: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::new(format!(
            "invalid value: {}, expected {expected}",
            kind(&unexpected)
        ))
    }

    fn unknown_variant(_variant: &str, expected: &'static [&'static str]) -> Self {
        Self::new(format!("unknown variant, expected {}", one_of(expected)))
    }

    fn unknown_field(_field: &str, expected: &'static [&'static str]) -> Self {
        Self::new(format!("unknown field, expected {}", one_of(expected)))
    }
}

fn kind<'a>(unexpected: &Unexpected<'a>) -> &'a str {
    match unexpected {
        Unexpected::Bool(_) => "boolean",
        Unexpected::Unsigned(_) | Unexpected::Signed(_) | Unexpected::Float(_) => "number",
        Unexpected::Char(_) => "character",
        Unexpected::Str(_) => "string",
        Unexpected::Bytes(_) => "bytes",
        Unexpected::Unit => "null",
        Unexpected::Option => "option",
        Unexpected::NewtypeStruct => "newtype struct",
        Unexpected::Seq => "array",
        Unexpected::Map => "object",
        Unexpected::Enum => "enum",
        Unexpected::UnitVariant => "unit variant",
        Unexpected::NewtypeVariant => "newtype variant",
        Unexpected::TupleVariant => "tuple variant",
        Unexpected::StructVariant => "struct variant",
        Unexpected::Other(label) => label,
    }
}

fn one_of(names: &[&str]) -> String {
    match names {
        [] => "nothing".to_owned(),
        [name] => format!("`{name}`"),
        names => format!(
            "one of {}",
            names
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn unexpected(value: &Value) -> Unexpected<'static> {
    match value {
        Value::Null => Unexpected::Unit,
        Value::Bool(value) => Unexpected::Bool(*value),
        Value::Number(_) => Unexpected::Other("number"),
        Value::String(_) => Unexpected::Str(""),
        Value::Array(_) => Unexpected::Seq,
        Value::Object(_) => Unexpected::Map,
    }
}

type Error = StrictJsonError;

pub fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, StrictJsonError> {
    T::deserialize(RequestValue::root(value))
}

#[derive(Clone, Copy)]
enum Path<'a> {
    Root,
    Field(&'a Path<'a>, &'a str),
    Index(&'a Path<'a>, usize),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut segments = Vec::new();
        let mut path = self;
        loop {
            match path {
                Path::Root => break,
                Path::Field(parent, _) | Path::Index(parent, _) => {
                    segments.push(path);
                    path = *parent;
                }
            }
        }
        for (position, segment) in segments.iter().rev().enumerate() {
            match segment {
                Path::Field(_, name) if position == 0 => formatter.write_str(name)?,
                Path::Field(_, name) => write!(formatter, ".{name}")?,
                Path::Index(_, index) => write!(formatter, "[{index}]")?,
                Path::Root => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct RequestValue<'de, 'p> {
    value: &'de Value,
    path: &'p Path<'p>,
}

impl<'de> RequestValue<'de, 'static> {
    fn root(value: &'de Value) -> Self {
        Self {
            value,
            path: &Path::Root,
        }
    }
}

impl<'de, 'p> RequestValue<'de, 'p> {
    fn refuse<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        Err(Error::invalid_type(unexpected(self.value), &visitor))
    }

    fn visit_integer<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value.as_number().and_then(serde_json::Number::as_f64) {
            Some(number) if is_safe_integer(number) && number >= 0.0 => {
                visitor.visit_u64(number as u64)
            }
            Some(number) if is_safe_integer(number) => visitor.visit_i64(number as i64),
            Some(number) => visitor.visit_f64(number),
            None => self.refuse(visitor),
        }
    }

    fn visit_number<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value.as_number().and_then(serde_json::Number::as_f64) {
            Some(number) => visitor.visit_f64(number),
            None => self.refuse(visitor),
        }
    }

    fn visit_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::String(text) => visitor.visit_borrowed_str(text),
            _ => self.refuse(visitor),
        }
    }

    fn visit_null<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::Null => visitor.visit_unit(),
            _ => self.refuse(visitor),
        }
    }
}

macro_rules! entry_points {
    ($($method:ident => $visit:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
                self.$visit(visitor)
            }
        )*
    };
}

impl<'de, 'p> Deserializer<'de> for RequestValue<'de, 'p> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Error> {
        Err(Error::unsupported_shape())
    }

    entry_points! {
        deserialize_u8 => visit_integer,
        deserialize_u16 => visit_integer,
        deserialize_u32 => visit_integer,
        deserialize_u64 => visit_integer,
        deserialize_u128 => visit_integer,
        deserialize_i8 => visit_integer,
        deserialize_i16 => visit_integer,
        deserialize_i32 => visit_integer,
        deserialize_i64 => visit_integer,
        deserialize_i128 => visit_integer,
        deserialize_f32 => visit_number,
        deserialize_f64 => visit_number,
        deserialize_char => visit_string,
        deserialize_str => visit_string,
        deserialize_string => visit_string,
        deserialize_bytes => visit_string,
        deserialize_byte_buf => visit_string,
        deserialize_identifier => visit_string,
        deserialize_unit => visit_null,
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::Bool(value) => visitor.visit_bool(*value),
            _ => self.refuse(visitor),
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.visit_null(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        if name == REQUEST_JSON_TOKEN {
            visitor.visit_newtype_struct(RawJson(self.value))
        } else {
            visitor.visit_newtype_struct(self)
        }
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::Array(items) => {
                let mut access = Items {
                    items: items.iter().enumerate(),
                    path: self.path,
                };
                let value = visitor.visit_seq(&mut access)?;
                if access.items.len() == 0 {
                    Ok(value)
                } else {
                    Err(Error::invalid_length(
                        items.len(),
                        &"fewer elements in array",
                    ))
                }
            }
            other => Err(Error::invalid_type(unexpected(other), &visitor)),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.visit_object(visitor, Keys::Data)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.visit_object(visitor, Keys::Fields)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        const EXPECTED: &str = "a variant name or an object with one key naming the variant";
        match self.value {
            Value::String(name) => visitor.visit_enum(Variant {
                name,
                content: None,
                path: self.path,
            }),
            Value::Object(entries) => {
                let mut entries = entries.iter();
                match (entries.next(), entries.next()) {
                    (Some((name, content)), None) => visitor.visit_enum(Variant {
                        name,
                        content: Some(content),
                        path: self.path,
                    }),
                    _ => Err(Error::invalid_value(Unexpected::Map, &EXPECTED)),
                }
            }
            other => Err(Error::invalid_type(unexpected(other), &EXPECTED)),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn is_human_readable(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy)]
enum Keys {
    Fields,
    Data,
}

impl<'de, 'p> RequestValue<'de, 'p> {
    fn visit_object<V: Visitor<'de>>(self, visitor: V, keys: Keys) -> Result<V::Value, Error> {
        let Value::Object(entries) = self.value else {
            return Err(Error::invalid_type(unexpected(self.value), &visitor));
        };
        let mut access = Entries {
            entries: entries.iter(),
            pending: None,
            path: self.path,
            keys,
        };
        let value = visitor.visit_map(&mut access)?;
        if access.entries.len() == 0 {
            Ok(value)
        } else {
            Err(Error::invalid_length(
                entries.len(),
                &"fewer elements in map",
            ))
        }
    }
}

struct RawJson<'de>(&'de Value);

impl<'de> Deserializer<'de> for RawJson<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.0
            .deserialize_any(visitor)
            .map_err(|_| Error::custom("unreadable JSON value"))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
        identifier ignored_any
    }
}

struct Items<'de, 'p> {
    items: std::iter::Enumerate<std::slice::Iter<'de, Value>>,
    path: &'p Path<'p>,
}

impl<'de> SeqAccess<'de> for Items<'de, '_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        let Some((index, value)) = self.items.next() else {
            return Ok(None);
        };
        let path = Path::Index(self.path, index);
        seed.deserialize(RequestValue { value, path: &path })
            .map(Some)
            .map_err(|error| error.within(&path))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

struct Entries<'de, 'p> {
    entries: serde_json::map::Iter<'de>,
    pending: Option<(&'de str, &'de Value)>,
    path: &'p Path<'p>,
    keys: Keys,
}

impl<'de> MapAccess<'de> for Entries<'de, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        let Some((key, value)) = self.entries.next() else {
            return Ok(None);
        };
        self.pending = Some((key, value));
        seed.deserialize(BorrowedStrDeserializer::<Error>::new(key))
            .map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let (key, value) = self
            .pending
            .take()
            .ok_or_else(|| Error::custom("a map value was read before its key"))?;
        let path = match self.keys {
            Keys::Fields => Path::Field(self.path, key),
            Keys::Data => *self.path,
        };
        seed.deserialize(RequestValue { value, path: &path })
            .map_err(|error| error.within(&path))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

struct Variant<'de, 'p> {
    name: &'de str,
    content: Option<&'de Value>,
    path: &'p Path<'p>,
}

impl<'de, 'p> EnumAccess<'de> for Variant<'de, 'p> {
    type Error = Error;
    type Variant = VariantContent<'de, 'p>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, VariantContent<'de, 'p>), Error> {
        let variant = seed.deserialize(BorrowedStrDeserializer::<Error>::new(self.name))?;
        Ok((
            variant,
            VariantContent {
                content: self.content,
                path: self.path,
            },
        ))
    }
}

struct VariantContent<'de, 'p> {
    content: Option<&'de Value>,
    path: &'p Path<'p>,
}

impl<'de, 'p> VariantContent<'de, 'p> {
    fn content(self, expected: &'static str) -> Result<RequestValue<'de, 'p>, Error> {
        let path = self.path;
        self.content
            .map(|value| RequestValue { value, path })
            .ok_or_else(|| Error::invalid_type(Unexpected::UnitVariant, &expected))
    }
}

impl<'de> VariantAccess<'de> for VariantContent<'de, '_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        match self.content {
            None => Ok(()),
            Some(_) => Err(Error::invalid_type(Unexpected::Map, &"a variant name")),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.content("newtype variant")?)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Error> {
        self.content("tuple variant")?.deserialize_seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.content("struct variant")?
            .deserialize_struct("", &[], visitor)
    }
}

#[cfg(test)]
mod tests;
