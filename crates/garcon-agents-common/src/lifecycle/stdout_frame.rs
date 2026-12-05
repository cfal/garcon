use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("emitted an oversized JSON frame")]
pub struct StdoutFrameTooLarge;

#[derive(Debug, thiserror::Error)]
pub enum StdoutFrameReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    TooLarge(#[from] StdoutFrameTooLarge),
}

/// Reads one byte line, returning whether an LF terminated it.
pub async fn read_stdout_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<bool, StdoutFrameReadError> {
    line.clear();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(false);
        }
        let end = chunk.iter().position(|&byte| byte == b'\n');
        let len = end.map_or(chunk.len(), |index| index + 1);
        append_stdout_frame(line, &chunk[..len], max_bytes)?;
        reader.consume(len);
        if end.is_some() {
            return Ok(true);
        }
    }
}

/// Appends a chunk of one line. A trailing LF is framing, not payload.
pub fn append_stdout_frame(
    line: &mut Vec<u8>,
    chunk: &[u8],
    max_bytes: usize,
) -> Result<(), StdoutFrameTooLarge> {
    let payload = chunk.strip_suffix(b"\n").unwrap_or(chunk);
    if payload.len() > max_bytes.saturating_sub(line.len()) {
        return Err(StdoutFrameTooLarge);
    }
    let len = line.len() + payload.len();
    if len > line.capacity() {
        // Amortize growth without doubling past the frame ceiling.
        let cap = line.capacity().saturating_mul(2).min(max_bytes);
        line.reserve_exact(len.max(cap) - line.len());
    }
    line.extend_from_slice(payload);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn oversized_line_does_not_buffer_the_rest_of_the_line() {
        let input = b"12345678\n123456789abcdefghijklmnop\n";
        let mut reader = BufReader::with_capacity(3, input.as_slice());
        let mut line = Vec::new();
        assert!(read_stdout_frame(&mut reader, &mut line, 8).await.unwrap());
        assert_eq!(line, b"12345678");
        assert!(matches!(
            read_stdout_frame(&mut reader, &mut line, 8).await,
            Err(StdoutFrameReadError::TooLarge(_))
        ));
        assert!(line.len() <= 8);
        assert!(line.capacity() <= 8);
        assert!(reader.get_ref().starts_with(b"abcdefghijklmnop"));
    }
}
