//! Non-negative integers that the browser reads as JavaScript numbers.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A count the browser reads as a JavaScript number. The value is at most
/// `Number.MAX_SAFE_INTEGER`, so it survives the round trip exactly and
/// serializes as the same JSON integer a JavaScript number would.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JsSafeU64(u64);

impl JsSafeU64 {
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self((1 << 53) - 1);

    pub const fn new(value: u64) -> Option<Self> {
        if value <= Self::MAX.0 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Converts a count, saturating at `MAX`. Only unsigned sources have a
    /// saturating conversion, so a negative value cannot become `MAX`.
    pub const fn saturating_from_u64(value: u64) -> Self {
        if value > Self::MAX.0 {
            Self::MAX
        } else {
            Self(value)
        }
    }

    /// Converts a length or count, saturating at `MAX`.
    pub fn saturating_from_usize(value: usize) -> Self {
        u64::try_from(value).map_or(Self::MAX, Self::saturating_from_u64)
    }

    /// Converts a JavaScript number that is a non-negative safe integer.
    pub fn from_f64(value: f64) -> Option<Self> {
        if value.fract() == 0.0 && (0.0..=Self::MAX.as_f64()).contains(&value) {
            Self::new(value as u64)
        } else {
            None
        }
    }

    /// Converts a JavaScript number that should be a count. A value above the
    /// safe range saturates at `MAX`, and a negative, fractional or NaN value
    /// is zero.
    pub fn saturating_from_f64(value: f64) -> Self {
        Self::from_f64(value).unwrap_or(if value > Self::MAX.as_f64() {
            Self::MAX
        } else {
            Self::ZERO
        })
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// The value as a JavaScript number, which holds it exactly.
    pub const fn as_f64(self) -> f64 {
        self.0 as f64
    }

    pub fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0).min(Self::MAX.0))
    }
}

impl Serialize for JsSafeU64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for JsSafeU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SafeInteger;

        impl de::Visitor<'_> for SafeInteger {
            type Value = JsSafeU64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a non-negative integer no larger than 2^53 - 1")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<JsSafeU64, E> {
                JsSafeU64::new(value)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Unsigned(value), &self))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<JsSafeU64, E> {
                u64::try_from(value)
                    .ok()
                    .and_then(JsSafeU64::new)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Signed(value), &self))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<JsSafeU64, E> {
                JsSafeU64::from_f64(value)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Float(value), &self))
            }
        }

        deserializer.deserialize_u64(SafeInteger)
    }
}

#[cfg(test)]
mod tests {
    use garcon_js::Number;

    use super::*;

    #[test]
    fn serializes_every_value_as_the_javascript_number_would() {
        let mut value: u64 = 1;
        let mut samples = vec![0, 1, 9, 10, 99, 100, 123_456_789, JsSafeU64::MAX.get()];
        while value < JsSafeU64::MAX.get() {
            samples.extend([value - 1, value, value + 1]);
            value = value.saturating_mul(7).saturating_add(3);
        }
        for value in samples
            .into_iter()
            .filter(|value| *value <= JsSafeU64::MAX.get())
        {
            let safe = JsSafeU64::new(value).unwrap();
            assert_eq!(
                serde_json::to_string(&safe).unwrap(),
                serde_json::to_string(&Number(safe.as_f64())).unwrap(),
                "{value}"
            );
        }
    }

    #[test]
    fn saturates_unsigned_sources_at_the_largest_safe_integer() {
        let max = JsSafeU64::MAX.get();
        for (value, expected) in [(0, 0), (7, 7), (max, max), (max + 1, max), (u64::MAX, max)] {
            assert_eq!(
                JsSafeU64::saturating_from_u64(value).get(),
                expected,
                "{value}"
            );
        }
        assert_eq!(JsSafeU64::saturating_from_usize(0), JsSafeU64::ZERO);
        assert_eq!(JsSafeU64::saturating_from_usize(7).get(), 7);
        assert_eq!(JsSafeU64::saturating_from_usize(usize::MAX), JsSafeU64::MAX);
    }

    #[test]
    fn accepts_only_non_negative_safe_integers() {
        let read = |json: &str| garcon_js::json::from_str::<JsSafeU64>(json).ok();
        assert_eq!(read("0"), Some(JsSafeU64::ZERO));
        assert_eq!(read("-0"), Some(JsSafeU64::ZERO));
        assert_eq!(read("3.0"), JsSafeU64::new(3));
        assert_eq!(read("9007199254740991"), Some(JsSafeU64::MAX));
        for rejected in ["9007199254740992", "-1", "1.5", "1e400", "\"1\"", "null"] {
            assert_eq!(read(rejected), None, "{rejected}");
        }
        assert_eq!(JsSafeU64::new(1 << 53), None);
        assert_eq!(
            JsSafeU64::saturating_from_f64(f64::INFINITY),
            JsSafeU64::MAX
        );
        assert_eq!(JsSafeU64::saturating_from_f64(1e300), JsSafeU64::MAX);
        for zero in [-2.0, 2.5, f64::NAN, f64::NEG_INFINITY] {
            assert_eq!(
                JsSafeU64::saturating_from_f64(zero),
                JsSafeU64::ZERO,
                "{zero}"
            );
        }
        assert_eq!(
            JsSafeU64::MAX.saturating_add(JsSafeU64::new(1).unwrap()),
            JsSafeU64::MAX
        );
    }
}
