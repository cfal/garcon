use std::{cell::Cell, io};

use zstd::bulk::{Compressor, Decompressor};

pub(crate) const CREATE_DECODER: &str = "ledger.block.create_decoder";
pub const BLOCK_MAX_ROWS: usize = 64;
pub const BLOCK_MAX_PAYLOAD_BYTES: usize = 512 * 1024;
pub const BLOCK_LAYOUT_VERSION: u8 = 1;
const COMPRESSION_LEVEL: i32 = 3;
const ABSENT: u8 = 0;
const PRESENT: u8 = 1;
const LAYOUT_HEADER_BYTES: usize = 1 + 4;
const LENGTH_BYTES: usize = 4;
const SQLITE_MAX_VALUE_BYTES: u64 = 1_000_000_000;
const BLOCK_MAX_KIND_BYTES: usize = 1024;
const FRAME_HEADER_MAX_BYTES: usize = 18;
const ZSTD_BLOCK_HEADER_BYTES: u64 = 3;
const ZSTD_BLOCK_MAX_BYTES: u64 = 128 * 1024;
const PEEK_INPUT_BUDGET: u64 =
    FRAME_HEADER_MAX_BYTES as u64 + ZSTD_BLOCK_HEADER_BYTES + ZSTD_BLOCK_MAX_BYTES;
const BLOCK_WINDOW_LOG_MAX: u32 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRowRef<'a> {
    pub kind: &'a str,
    pub at: &'a str,
    pub client_message_id: Option<&'a str>,
    pub payload_json: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRow {
    pub kind: String,
    pub at: String,
    pub client_message_id: Option<String>,
    pub payload_json: String,
}

impl BlockRow {
    pub fn borrowed(&self) -> BlockRowRef<'_> {
        BlockRowRef {
            kind: &self.kind,
            at: &self.at,
            client_message_id: self.client_message_id.as_deref(),
            payload_json: &self.payload_json,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockExtent {
    pub start_ordinal: u64,
    pub end_ordinal: u64,
    pub raw_bytes: u64,
}

impl BlockExtent {
    pub fn row_count(self) -> Result<usize, BlockError> {
        let span = self
            .end_ordinal
            .checked_sub(self.start_ordinal)
            .filter(|&span| self.start_ordinal >= 1 && span < BLOCK_MAX_ROWS as u64)
            .ok_or(BlockError::InvalidRange)?;
        Ok(span as usize + 1)
    }
}

impl BlockRowRef<'_> {
    pub fn encoded_bytes(self) -> usize {
        encoded_row_bytes(
            self.kind,
            self.at,
            self.client_message_id,
            self.payload_json.len(),
        )
    }
}

pub fn encoded_row_bytes(
    kind: &str,
    at: &str,
    client_message_id: Option<&str>,
    payload_bytes: usize,
) -> usize {
    let identity = client_message_id.map_or(0, |id| LENGTH_BYTES + id.len());
    LENGTH_BYTES
        + kind.len()
        + LENGTH_BYTES
        + at.len()
        + 1
        + identity
        + LENGTH_BYTES
        + payload_bytes
}

fn max_raw_bytes(rows: usize) -> u64 {
    let rows_bytes = if rows > 1 {
        BLOCK_MAX_PAYLOAD_BYTES as u64
    } else {
        SQLITE_MAX_VALUE_BYTES
    };
    LAYOUT_HEADER_BYTES as u64 + rows_bytes
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedBlock {
    pub extent: BlockExtent,
    pub max_row_bytes: u64,
    pub payload_zstd: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockBudget {
    rows: usize,
    encoded_bytes: usize,
}

impl BlockBudget {
    pub fn admits(self, encoded_bytes: usize) -> bool {
        self.rows == 0
            || (self.rows < BLOCK_MAX_ROWS
                && self.encoded_bytes.saturating_add(encoded_bytes) <= BLOCK_MAX_PAYLOAD_BYTES)
    }

    pub fn add(&mut self, encoded_bytes: usize) {
        self.rows += 1;
        self.encoded_bytes = self.encoded_bytes.saturating_add(encoded_bytes);
    }

    pub fn is_full(self) -> bool {
        self.rows >= BLOCK_MAX_ROWS || self.encoded_bytes >= BLOCK_MAX_PAYLOAD_BYTES
    }

    pub fn rows(self) -> usize {
        self.rows
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockPlan {
    pub block_rows: Vec<usize>,
    pub tail_rows: usize,
}

pub fn plan_blocks(encoded_row_bytes: &[usize]) -> BlockPlan {
    let mut block_rows = Vec::new();
    let mut budget = BlockBudget::default();
    for &bytes in encoded_row_bytes {
        if !budget.admits(bytes) {
            block_rows.push(budget.rows());
            budget = BlockBudget::default();
        }
        budget.add(bytes);
    }
    if budget.is_full() {
        block_rows.push(budget.rows());
        budget = BlockBudget::default();
    }
    BlockPlan {
        block_rows,
        tail_rows: budget.rows(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BlockError {
    #[error("Transcript block has no rows")]
    Empty,
    #[error("Transcript block exceeds its row or payload budget")]
    OverBudget,
    #[error("Transcript block field is too large to encode")]
    FieldTooLarge,
    #[error("Transcript block ordinal range is invalid")]
    InvalidRange,
    #[error("Transcript block compression failed: {0}")]
    Compression(#[source] io::Error),
    #[error("Transcript block decompression failed: {0}")]
    Decompression(#[source] io::Error),
    #[error("Transcript block input read failed: {0}")]
    Read(#[source] io::Error),
    #[error("Transcript block holds {actual} bytes where {expected} were recorded")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("Transcript block layout version {0} is not supported")]
    UnsupportedVersion(u8),
    #[error("Transcript block is truncated")]
    Truncated,
    #[error("Transcript block has trailing bytes")]
    TrailingBytes,
    #[error("Transcript block holds {actual} rows where its range needs {expected}")]
    RowCountMismatch { expected: usize, actual: usize },
    #[error("Transcript block has an invalid presence marker")]
    InvalidMarker,
    #[error("Transcript block text is not valid UTF-8")]
    InvalidUtf8,
    #[error("Transcript block records {recorded} raw bytes, more than a {rows}-row block can hold")]
    RawSizeOutOfBounds { recorded: u64, rows: usize },
    #[error("Transcript block frame does not record its content size")]
    MissingContentSize,
    #[error("Transcript block row kind of {0} bytes is longer than any row kind")]
    KindTooLong(usize),
}

pub struct BlockEncoder {
    compressor: Compressor<'static>,
}

impl BlockEncoder {
    pub fn new() -> Result<Self, BlockError> {
        let mut compressor = Compressor::new(COMPRESSION_LEVEL).map_err(BlockError::Compression)?;
        compressor
            .include_checksum(true)
            .map_err(BlockError::Compression)?;
        Ok(Self { compressor })
    }

    pub fn seal(
        &mut self,
        start_ordinal: u64,
        rows: &[BlockRowRef<'_>],
    ) -> Result<SealedBlock, BlockError> {
        let count = rows.len();
        if count == 0 {
            return Err(BlockError::Empty);
        }
        if count > BLOCK_MAX_ROWS {
            return Err(BlockError::OverBudget);
        }
        if let Some(row) = rows
            .iter()
            .find(|row| row.kind.len() > BLOCK_MAX_KIND_BYTES)
        {
            return Err(BlockError::KindTooLong(row.kind.len()));
        }
        let end_ordinal = start_ordinal
            .checked_add(count as u64 - 1)
            .filter(|_| start_ordinal >= 1)
            .ok_or(BlockError::InvalidRange)?;
        let raw = encode_layout(rows)?;
        if raw.len() as u64 > max_raw_bytes(count) {
            return Err(BlockError::OverBudget);
        }
        let payload_zstd = self
            .compressor
            .compress(&raw)
            .map_err(BlockError::Compression)?;
        Ok(SealedBlock {
            extent: BlockExtent {
                start_ordinal,
                end_ordinal,
                raw_bytes: raw.len() as u64,
            },
            max_row_bytes: rows
                .iter()
                .map(|row| row.payload_json.len() as u64)
                .max()
                .unwrap_or(0),
            payload_zstd,
        })
    }
}

pub fn open_block(extent: BlockExtent, payload_zstd: &[u8]) -> Result<Vec<BlockRow>, BlockError> {
    BlockDecoder::default().open(extent, payload_zstd)
}

#[derive(Default)]
pub struct BlockDecoder {
    decompressor: Cell<Option<Decompressor<'static>>>,
}

impl std::fmt::Debug for BlockDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockDecoder").finish_non_exhaustive()
    }
}

impl BlockDecoder {
    pub(crate) fn open(
        &self,
        extent: BlockExtent,
        payload_zstd: &[u8],
    ) -> Result<Vec<BlockRow>, BlockError> {
        let (expected_rows, capacity) = checked_frame(extent, payload_zstd)?;
        let mut decompressor = match self.decompressor.take() {
            Some(decompressor) => decompressor,
            None => {
                garcon_base::panic_containment::test_fault::reach_blocking_with(
                    CREATE_DECODER,
                    || format!("{:?}", std::thread::current().id()),
                );
                Decompressor::new().map_err(BlockError::Decompression)?
            }
        };
        let raw = decompressor.decompress(payload_zstd, capacity);
        self.decompressor.set(Some(decompressor));
        let raw = raw.map_err(BlockError::Decompression)?;
        if raw.len() != capacity {
            return Err(BlockError::SizeMismatch {
                expected: extent.raw_bytes,
                actual: raw.len() as u64,
            });
        }
        decode_layout(&raw, expected_rows)
    }
}

pub fn open_block_kind_from(
    extent: BlockExtent,
    payload_zstd: impl io::Read,
) -> Result<String, BlockError> {
    let mut payload_zstd = io::Read::take(PeekInput(payload_zstd), PEEK_INPUT_BUDGET);
    let mut frame_header = [0_u8; FRAME_HEADER_MAX_BYTES];
    let filled = read_available(&mut payload_zstd, &mut frame_header)?;
    let frame_header = frame_header.get(..filled).ok_or(BlockError::Truncated)?;
    let (expected_rows, capacity) = checked_frame(extent, frame_header)?;
    let mut decoder = zstd::stream::read::Decoder::new(io::Read::chain(frame_header, payload_zstd))
        .map_err(peek_read_error)?;
    decoder
        .window_log_max(BLOCK_WINDOW_LOG_MAX)
        .map_err(BlockError::Decompression)?;
    let mut header = [0_u8; LAYOUT_HEADER_BYTES + LENGTH_BYTES];
    read_prefix(&mut decoder, &mut header)?;
    let mut reader = LayoutReader {
        raw: &header,
        offset: 0,
    };
    reader.read_header(expected_rows)?;
    let length = reader.length()?;
    if length > BLOCK_MAX_KIND_BYTES {
        return Err(BlockError::KindTooLong(length));
    }
    if length > capacity.saturating_sub(header.len()) {
        return Err(BlockError::Truncated);
    }
    let mut kind = vec![0_u8; length];
    read_prefix(&mut decoder, &mut kind)?;
    String::from_utf8(kind).map_err(|_| BlockError::InvalidUtf8)
}

struct PeekInput<R>(R);

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct PeekInputError(io::Error);

impl<R: io::Read> io::Read for PeekInput<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0
            .read(bytes)
            .map_err(|error| io::Error::new(error.kind(), PeekInputError(error)))
    }
}

fn peek_read_error(error: io::Error) -> BlockError {
    match error.downcast::<PeekInputError>() {
        Ok(input) => BlockError::Read(input.0),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => BlockError::Truncated,
        Err(error) => BlockError::Decompression(error),
    }
}

fn read_available(reader: &mut impl io::Read, buffer: &mut [u8]) -> Result<usize, BlockError> {
    let mut filled = 0;
    while let Some(rest) = buffer.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        match reader.read(rest) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(peek_read_error(error)),
        }
    }
    Ok(filled)
}

fn read_prefix(reader: &mut impl io::Read, buffer: &mut [u8]) -> Result<(), BlockError> {
    reader.read_exact(buffer).map_err(peek_read_error)
}

fn checked_frame(extent: BlockExtent, payload_zstd: &[u8]) -> Result<(usize, usize), BlockError> {
    let expected_rows = extent.row_count()?;
    if extent.raw_bytes > max_raw_bytes(expected_rows) {
        return Err(BlockError::RawSizeOutOfBounds {
            recorded: extent.raw_bytes,
            rows: expected_rows,
        });
    }
    match zstd::zstd_safe::get_frame_content_size(payload_zstd) {
        Ok(Some(size)) if size == extent.raw_bytes => {}
        Ok(Some(size)) => {
            return Err(BlockError::SizeMismatch {
                expected: extent.raw_bytes,
                actual: size,
            });
        }
        Ok(None) | Err(_) => return Err(BlockError::MissingContentSize),
    }
    let capacity = usize::try_from(extent.raw_bytes).map_err(|_| BlockError::SizeMismatch {
        expected: extent.raw_bytes,
        actual: 0,
    })?;
    if capacity < LAYOUT_HEADER_BYTES {
        return Err(BlockError::SizeMismatch {
            expected: extent.raw_bytes,
            actual: 0,
        });
    }
    Ok((expected_rows, capacity))
}

fn encode_layout(rows: &[BlockRowRef<'_>]) -> Result<Vec<u8>, BlockError> {
    let size = rows.iter().fold(LAYOUT_HEADER_BYTES, |sum, row| {
        sum.saturating_add(row.encoded_bytes())
    });
    let mut raw = Vec::with_capacity(size);
    raw.push(BLOCK_LAYOUT_VERSION);
    write_length(&mut raw, rows.len())?;
    for row in rows {
        write_text(&mut raw, row.kind)?;
        write_text(&mut raw, row.at)?;
        match row.client_message_id {
            Some(id) => {
                raw.push(PRESENT);
                write_text(&mut raw, id)?;
            }
            None => raw.push(ABSENT),
        }
        write_text(&mut raw, row.payload_json)?;
    }
    Ok(raw)
}

fn write_length(raw: &mut Vec<u8>, length: usize) -> Result<(), BlockError> {
    let length = u32::try_from(length).map_err(|_| BlockError::FieldTooLarge)?;
    raw.extend_from_slice(&length.to_le_bytes());
    Ok(())
}

fn write_text(raw: &mut Vec<u8>, text: &str) -> Result<(), BlockError> {
    write_length(raw, text.len())?;
    raw.extend_from_slice(text.as_bytes());
    Ok(())
}

fn decode_layout(raw: &[u8], expected_rows: usize) -> Result<Vec<BlockRow>, BlockError> {
    let mut reader = LayoutReader { raw, offset: 0 };
    reader.read_header(expected_rows)?;
    let mut rows = Vec::with_capacity(expected_rows);
    for _ in 0..expected_rows {
        let kind = reader.text()?;
        let at = reader.text()?;
        let client_message_id = match reader.byte()? {
            ABSENT => None,
            PRESENT => Some(reader.text()?),
            _ => return Err(BlockError::InvalidMarker),
        };
        let payload_json = reader.text()?;
        rows.push(BlockRow {
            kind,
            at,
            client_message_id,
            payload_json,
        });
    }
    if reader.offset != raw.len() {
        return Err(BlockError::TrailingBytes);
    }
    Ok(rows)
}

struct LayoutReader<'a> {
    raw: &'a [u8],
    offset: usize,
}

impl<'a> LayoutReader<'a> {
    fn read_header(&mut self, expected_rows: usize) -> Result<(), BlockError> {
        let version = self.byte()?;
        if version != BLOCK_LAYOUT_VERSION {
            return Err(BlockError::UnsupportedVersion(version));
        }
        let count = self.length()?;
        if count != expected_rows {
            return Err(BlockError::RowCountMismatch {
                expected: expected_rows,
                actual: count,
            });
        }
        Ok(())
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], BlockError> {
        let end = self
            .offset
            .checked_add(length)
            .filter(|&end| end <= self.raw.len())
            .ok_or(BlockError::Truncated)?;
        let bytes = self
            .raw
            .get(self.offset..end)
            .ok_or(BlockError::Truncated)?;
        self.offset = end;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, BlockError> {
        self.take(1)?.first().copied().ok_or(BlockError::Truncated)
    }

    fn length(&mut self) -> Result<usize, BlockError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| BlockError::Truncated)?;
        usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| BlockError::FieldTooLarge)
    }

    fn text(&mut self) -> Result<String, BlockError> {
        let length = self.length()?;
        std::str::from_utf8(self.take(length)?)
            .map(str::to_owned)
            .map_err(|_| BlockError::InvalidUtf8)
    }
}

#[cfg(test)]
mod tests;
