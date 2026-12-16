mod types;
pub use types::*;
pub const REVISION: u32 = 2;
pub const BEGIN_LIMIT: usize = 8 << 20;
pub const FRAME_LIMIT: usize = 2 << 20;
pub const TRAFFIC_LIMIT: usize = 64 << 20;
pub const HEADER_LEN: usize = 69;
pub fn header(profile: Profile, pass_id: &str) -> [u8; HEADER_LEN] {
    let mut out = [0; HEADER_LEN];
    out[..4].copy_from_slice(&REVISION.to_be_bytes());
    out[4..36].copy_from_slice(include_bytes!(concat!(env!("OUT_DIR"), "/abi")));
    out[36] = profile as u8;
    out[37..].copy_from_slice(pass_id.as_bytes());
    out
}
impl Profile {
    pub fn event_limit(self) -> usize {
        match self {
            Self::Interactive | Self::EmitOnly => 256,
            _ => 16384,
        }
    }
}
struct Buffer(Vec<u8>, usize);
impl std::io::Write for Buffer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if b.len() > self.1 - self.0.len() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub fn encode<T: serde::Serialize>(value: &T, limit: usize) -> Result<Vec<u8>, PassFailure> {
    let mut b = Buffer(Vec::new(), limit);
    serde_json::to_writer(&mut b, value).map_err(|_| PassFailure::Protocol)?;
    Ok(b.0)
}
struct Strict;
impl<'de> serde::Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Strict)
    }
}
impl<'de> serde::de::Visitor<'de> for Strict {
    type Value = Strict;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unique JSON fields")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Self, A::Error> {
        let mut keys = std::collections::BTreeSet::new();
        while let Some(k) = a.next_key::<String>()? {
            if !keys.insert(k) {
                return Err(serde::de::Error::custom("duplicate key"));
            }
            a.next_value::<Strict>()?;
        }
        Ok(self)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Self, A::Error> {
        while a.next_element::<Strict>()?.is_some() {}
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
}
pub fn decode<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    limit: usize,
) -> Result<T, PassFailure> {
    if bytes.len() > limit {
        return Err(PassFailure::Protocol);
    }
    let mut stream = serde_json::Deserializer::from_slice(bytes).into_iter::<Strict>();
    if !matches!(stream.next(), Some(Ok(_))) || stream.byte_offset() != bytes.len() {
        return Err(PassFailure::Protocol);
    }
    T::deserialize(&mut serde_json::Deserializer::from_slice(bytes))
        .map_err(|_| PassFailure::Protocol)
}
