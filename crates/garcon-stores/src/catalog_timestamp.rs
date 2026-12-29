use garcon_js::clock::{InvalidTimeValue, parse_iso_timestamp, to_iso_string};

#[derive(Clone, Copy)]
pub(crate) struct CatalogTimestamp(i64);

impl CatalogTimestamp {
    pub(crate) fn new(epoch_ms: i64) -> Result<Self, InvalidTimeValue> {
        const DATE_LIMIT_MS: u64 = 8_640_000_000_000_000;
        if epoch_ms.unsigned_abs() > DATE_LIMIT_MS {
            return Err(InvalidTimeValue);
        }
        Ok(Self(epoch_ms))
    }

    pub(crate) fn monotonic_iso_after(self, previous: &str) -> Result<String, InvalidTimeValue> {
        let previous = parse_iso_timestamp(previous).ok_or(InvalidTimeValue)?;
        to_iso_string(self.0.max(previous + 1))
    }

    #[cfg(test)]
    pub(crate) fn fixture(iso: &str) -> Self {
        Self(parse_iso_timestamp(iso).unwrap())
    }
}
