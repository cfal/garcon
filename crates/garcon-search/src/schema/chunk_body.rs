use std::io;

use rusqlite::types::ValueRef;
use thiserror::Error;
use zstd::bulk::{Compressor, Decompressor};

use super::SEARCH_INGEST_ROW_MAX_BYTES;

#[cfg(test)]
mod tests;

const CHUNK_BODY_ZSTD_LEVEL: i32 = 3;
pub(crate) const CHUNK_BODY_INVALID: &str = "SEARCH_CHUNK_BODY_INVALID";

#[derive(Debug, Error)]
#[error("{}", CHUNK_BODY_INVALID)]
pub struct ChunkBodyError(#[source] io::Error);

impl ChunkBodyError {
    fn invalid_data(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self(io::Error::new(io::ErrorKind::InvalidData, source))
    }
}

pub(crate) struct ChunkBodyEncoder(Compressor<'static>);

impl ChunkBodyEncoder {
    pub(crate) fn new() -> io::Result<Self> {
        let mut compressor = Compressor::new(CHUNK_BODY_ZSTD_LEVEL)?;
        compressor.include_checksum(true)?;
        Ok(Self(compressor))
    }

    pub(crate) fn encode(&mut self, body: &str) -> io::Result<Vec<u8>> {
        self.0.compress(body.as_bytes())
    }
}

pub(crate) struct ChunkBodyDecoder(Decompressor<'static>);

impl ChunkBodyDecoder {
    pub(crate) fn new() -> io::Result<Self> {
        Decompressor::new().map(Self)
    }

    pub(crate) fn decode(&mut self, blob: &[u8]) -> Result<String, ChunkBodyError> {
        let bytes = self
            .0
            .decompress(blob, SEARCH_INGEST_ROW_MAX_BYTES)
            .map_err(ChunkBodyError)?;
        if bytes.is_empty() {
            return Err(ChunkBodyError::invalid_data("empty chunk body"));
        }
        String::from_utf8(bytes).map_err(ChunkBodyError::invalid_data)
    }

    pub(crate) fn decode_value(&mut self, value: ValueRef<'_>) -> Result<String, ChunkBodyError> {
        match value {
            ValueRef::Blob(blob) => self.decode(blob),
            _ => Err(ChunkBodyError::invalid_data("chunk body is not a blob")),
        }
    }
}
