use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Number;

use super::{SCRIPT_MAX_DEPTH, SCRIPT_MAX_VALUE_BYTES};

pub type ScriptObject = BTreeMap<String, ScriptValue>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ScriptValue {
    Bool(bool),
    Number(Number),
    String(String),
    Null,
    Array(Vec<ScriptValue>),
    Object(ScriptObject),
}

impl<'de> Deserialize<'de> for ScriptValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_value(false, deserializer)
    }
}

fn deserialize_value<'de, D: Deserializer<'de>>(
    nullable: bool,
    deserializer: D,
) -> Result<ScriptValue, D::Error> {
    let mut remaining = 8 * SCRIPT_MAX_VALUE_BYTES;
    ValueSeed {
        depth: 0,
        remaining: &mut remaining,
        nullable,
    }
    .deserialize(deserializer)
}

pub fn returned_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ScriptValue, D::Error> {
    match deserialize_value(true, deserializer)? {
        ScriptValue::Null => Err(de::Error::custom("a null return has the null kind")),
        value => Ok(value),
    }
}

pub(crate) fn nullable_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ScriptValue, D::Error> {
    deserialize_value(true, deserializer)
}

#[derive(Deserialize)]
pub(crate) struct NullableValue(
    #[serde(deserialize_with = "nullable_value")] pub(crate) ScriptValue,
);

pub fn object_is_valid(object: &ScriptObject) -> bool {
    object_depth_is_valid(object)
        && super::script_fits_encoded(object, super::SCRIPT_MAX_VALUE_BYTES)
}

pub fn object_depth_is_valid(object: &ScriptObject) -> bool {
    object.values().all(|value| value.depth_is_valid(0))
}

impl ScriptValue {
    pub fn depth_is_valid(&self, depth: usize) -> bool {
        match self {
            Self::Array(items) => {
                depth < SCRIPT_MAX_DEPTH && items.iter().all(|item| item.depth_is_valid(depth + 1))
            }
            Self::Object(fields) => {
                depth < SCRIPT_MAX_DEPTH
                    && fields.values().all(|value| value.depth_is_valid(depth + 1))
            }
            Self::Number(number) => !number.is_u64() || number.as_i64().is_some(),
            Self::String(_) | Self::Bool(_) | Self::Null => true,
        }
    }
}

struct ValueSeed<'a> {
    depth: usize,
    remaining: &'a mut usize,
    nullable: bool,
}

impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = ScriptValue;

    fn deserialize<D: Deserializer<'de>>(
        mut self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.charge(8)?;
        deserializer.deserialize_any(self)
    }
}

impl ValueSeed<'_> {
    fn charge<E: de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        *self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(|| E::custom("script data exceeds the size limit"))?;
        Ok(())
    }

    fn check_depth<E: de::Error>(&self) -> Result<(), E> {
        if self.depth >= SCRIPT_MAX_DEPTH {
            return Err(E::custom("script data exceeds the nesting limit"));
        }
        Ok(())
    }
}

impl<'de> Visitor<'de> for ValueSeed<'_> {
    type Value = ScriptValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a script value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(ScriptValue::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(ScriptValue::Number(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        self.visit_i64(
            i64::try_from(value).map_err(|_| E::custom("script integer is out of range"))?,
        )
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        Number::from_f64(value)
            .map(ScriptValue::Number)
            .ok_or_else(|| E::custom("script numbers must be finite"))
    }

    fn visit_str<E: de::Error>(mut self, value: &str) -> Result<Self::Value, E> {
        self.charge(value.len())?;
        Ok(ScriptValue::String(value.to_owned()))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        self.nullable
            .then_some(ScriptValue::Null)
            .ok_or_else(|| E::custom("script data cannot be null"))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut values: A) -> Result<Self::Value, A::Error> {
        self.check_depth()?;
        let mut result = Vec::new();
        while let Some(value) = values.next_element_seed(ValueSeed {
            depth: self.depth + 1,
            remaining: self.remaining,
            nullable: self.nullable,
        })? {
            result.push(value);
        }
        Ok(ScriptValue::Array(result))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut values: A) -> Result<Self::Value, A::Error> {
        self.check_depth()?;
        let mut result = ScriptObject::new();
        while let Some(key) = values.next_key::<String>()? {
            self.charge(key.len())?;
            let value = values.next_value_seed(ValueSeed {
                depth: self.depth + 1,
                remaining: self.remaining,
                nullable: self.nullable,
            })?;
            if result.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate script data key"));
            }
        }
        Ok(ScriptValue::Object(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_decode_budget_is_512_kib_independent_of_step_limit() {
        let budget: usize = 512 << 10;
        let exact = format!("\"{}\"", "x".repeat(budget - 8));
        assert!(garcon_js::json::from_str::<ScriptValue>(&exact).is_ok());
        let over = format!("\"{}\"", "x".repeat(budget - 7));
        assert!(garcon_js::json::from_str::<ScriptValue>(&over).is_err());
    }

    #[test]
    fn only_a_returned_value_holds_null() {
        let nested = r#"{"a":[1,null]}"#;
        assert!(garcon_js::json::from_str::<ScriptValue>(nested).is_err());
        assert!(garcon_js::json::from_str::<ScriptValue>("null").is_err());
        assert_eq!(
            garcon_js::json::from_str::<Option<ScriptValue>>("null").unwrap(),
            None
        );
        assert_eq!(
            returned_value(&mut serde_json::Deserializer::from_str(nested)).unwrap(),
            ScriptValue::Object(ScriptObject::from([(
                "a".into(),
                ScriptValue::Array(vec![ScriptValue::Number(1.into()), ScriptValue::Null])
            )]))
        );
        assert!(returned_value(&mut serde_json::Deserializer::from_str("null")).is_err());
        assert_eq!(
            nullable_value(&mut serde_json::Deserializer::from_str("null")).unwrap(),
            ScriptValue::Null
        );
        assert_eq!(
            serde_json::to_string(&ScriptValue::Array(vec![ScriptValue::Null])).unwrap(),
            "[null]"
        );
    }
}
