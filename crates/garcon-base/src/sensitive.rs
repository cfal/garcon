use std::fmt;

use zeroize::Zeroizing;

pub struct SensitiveString(Zeroizing<String>);

impl SensitiveString {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn duplicate(&self) -> Self {
        Self::new(self.0.as_str().to_owned())
    }
}

impl From<String> for SensitiveString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl fmt::Debug for SensitiveString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SensitiveString([redacted])")
    }
}

impl PartialEq for SensitiveString {
    fn eq(&self, other: &Self) -> bool {
        let (left, right) = (self.0.as_bytes(), other.0.as_bytes());
        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .fold(0u8, |difference, (left, right)| difference | (left ^ right))
                == 0
    }
}

impl Eq for SensitiveString {}

pub struct SensitiveBytes(Zeroizing<Vec<u8>>);

impl SensitiveBytes {
    pub fn new(value: Vec<u8>) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn with_capacity(length: u64) -> Self {
        let capacity = usize::try_from(length.saturating_add(1)).unwrap_or_default();
        Self::new(Vec::with_capacity(capacity))
    }

    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn expose_mut(&mut self) -> &mut Vec<u8> {
        &mut self.0
    }
}

impl fmt::Debug for SensitiveBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SensitiveBytes([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_value() {
        let canary = "synthetic-sensitive-canary";
        let value = SensitiveString::new(canary.into());
        assert!(!format!("{value:?}").contains(canary));
        assert!(!format!("{:?}", SensitiveBytes::new(canary.into())).contains(canary));
        assert_eq!(value.expose(), canary);
    }

    #[test]
    fn equality_compares_whole_values() {
        let value = SensitiveString::new("synthetic-a".into());
        assert_eq!(value, value.duplicate());
        assert_ne!(value, SensitiveString::new("synthetic-b".into()));
        assert_ne!(value, SensitiveString::new("synthetic-".into()));
    }
}
