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
pub enum ChunkBodyError {
    #[error("{}", CHUNK_BODY_INVALID)]
    Invalid(#[source] io::Error),
    #[error(transparent)]
    Codec(io::Error),
}

impl ChunkBodyError {
    fn invalid_data(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Invalid(io::Error::new(io::ErrorKind::InvalidData, source))
    }
}

#[derive(Default)]
pub(crate) struct ChunkBodyEncoder(Option<Compressor<'static>>);

impl ChunkBodyEncoder {
    pub(crate) fn encode(&mut self, body: &str) -> io::Result<Vec<u8>> {
        let mut compressor = match self.0.take() {
            Some(compressor) => compressor,
            None => {
                let mut compressor = Compressor::new(CHUNK_BODY_ZSTD_LEVEL)?;
                compressor.include_checksum(true)?;
                compressor
            }
        };
        let encoded = compressor.compress(body.as_bytes());
        self.0 = Some(compressor);
        encoded
    }
}

#[derive(Default)]
pub(crate) struct ChunkBodyDecoder(Option<Decompressor<'static>>);

impl ChunkBodyDecoder {
    pub(crate) fn decode(&mut self, blob: &[u8]) -> Result<String, ChunkBodyError> {
        let mut decompressor = match self.0.take() {
            Some(decompressor) => decompressor,
            None => Decompressor::new().map_err(ChunkBodyError::Codec)?,
        };
        let decompressed = decompressor.decompress(blob, SEARCH_INGEST_ROW_MAX_BYTES);
        self.0 = Some(decompressor);
        let bytes = decompressed.map_err(ChunkBodyError::Invalid)?;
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
