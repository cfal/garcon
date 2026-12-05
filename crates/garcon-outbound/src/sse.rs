//! Ports `legacy/server-agents/common/src/shared/sse.ts`.

use futures::{Stream, StreamExt};
use garcon_interface::resources::ExecutorResult;

const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Debug, thiserror::Error)]
#[error("Provider SSE frame exceeds {limit} bytes")]
struct SseFrameTooLarge {
    limit: usize,
}

pub async fn read_sse_data_events<T, E>(
    body: impl Stream<Item = Result<T, E>> + Unpin,
    on_data: impl FnMut(&str) -> ExecutorResult<()>,
) -> ExecutorResult<()>
where
    T: AsRef<[u8]>,
    E: Into<Box<dyn std::error::Error>>,
{
    read_sse_data_events_with_limit(body, on_data, MAX_SSE_FRAME_BYTES).await
}

async fn read_sse_data_events_with_limit<T, E>(
    mut body: impl Stream<Item = Result<T, E>> + Unpin,
    mut on_data: impl FnMut(&str) -> ExecutorResult<()>,
    max_frame_bytes: usize,
) -> ExecutorResult<()>
where
    T: AsRef<[u8]>,
    E: Into<Box<dyn std::error::Error>>,
{
    let mut first_line = true;
    let mut first_frame = true;
    let mut frame = Vec::new();
    let mut line_start = 0;

    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(Into::into)?;
        for part in chunk.as_ref().split_inclusive(|byte| *byte == b'\n') {
            let line = part.strip_suffix(b"\n");
            let tail = line.unwrap_or(part);
            let prefix = &frame[line_start..];
            let trailing_cr = tail.last().or_else(|| prefix.last()) == Some(&b'\r');
            let content_bytes = prefix.len() + tail.len() - usize::from(trailing_cr);
            let blank = content_bytes == 0
                || first_line
                    && content_bytes == UTF8_BOM.len()
                    && prefix.iter().chain(tail).take(UTF8_BOM.len()).eq(UTF8_BOM);
            if line.is_some() && blank {
                emit_event(&frame[..line_start], first_frame, &mut on_data)?;
                first_frame = false;
                first_line = false;
                frame.clear();
                line_start = 0;
                continue;
            }
            // The final line ending and the empty line are framing. Until
            // the next LF arrives, up to three bytes could belong to them.
            if !blank && line_start + content_bytes > max_frame_bytes {
                return Err(SseFrameTooLarge {
                    limit: max_frame_bytes,
                }
                .into());
            }
            let len = frame.len() + part.len();
            if len > frame.capacity() {
                let cap = frame.capacity().saturating_mul(2).min(max_frame_bytes + 3);
                frame.reserve_exact(len.max(cap) - frame.len());
            }
            frame.extend_from_slice(part);
            if line.is_some() {
                first_line = false;
                line_start = frame.len();
            }
        }
    }
    emit_event(&frame, first_frame, &mut on_data)
}

fn emit_event(
    frame: &[u8],
    first: bool,
    on_data: &mut impl FnMut(&str) -> ExecutorResult<()>,
) -> ExecutorResult<()> {
    let frame = if first {
        frame.strip_prefix(UTF8_BOM).unwrap_or(frame)
    } else {
        frame
    };
    let mut data: Option<Vec<u8>> = None;
    for line in frame.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let value = if line == b"data" {
            Some(&[][..])
        } else {
            line.strip_prefix(b"data:")
                .map(|value| value.strip_prefix(b" ").unwrap_or(value))
        };
        if let Some(value) = value {
            if let Some(data) = &mut data {
                data.push(b'\n');
                data.extend_from_slice(value);
            } else {
                data = Some(value.to_vec());
            }
        }
    }
    if let Some(data) = data {
        on_data(&String::from_utf8_lossy(&data))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io;

    use futures::stream;

    use super::*;

    #[tokio::test]
    async fn emits_only_data_across_crlf_utf8_and_eof_boundaries() {
        let parts: &[&[u8]] = &[
            b"\xef",
            b"\xbb\xbfdata: caf\xc3",
            b"\xa9\r",
            b"\n:\n",
            b"id: ignored\ndata:\n\r\ndata\n\ndata:  extra space\ndata: \xff\n",
            b"data: eof",
        ];
        let mut events = Vec::new();
        read_sse_data_events(
            stream::iter(parts.iter().copied().map(Ok::<_, io::Error>)),
            |data| {
                events.push(data.to_owned());
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(events, ["caf\u{e9}\n", "", " extra space\n\u{fffd}\neof"]);
    }

    #[tokio::test]
    async fn stops_reading_when_the_sink_refuses_an_event() {
        let body = stream::iter([
            Ok::<_, io::Error>(b"data: accepted\n\n"),
            Err(io::Error::other("later source failure")),
        ]);
        let error = read_sse_data_events(body, |_| Err("sink refused".into()))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "sink refused");
    }

    #[tokio::test]
    async fn accepts_the_cap_but_refuses_an_oversized_event_before_another_read() {
        let frame = b": note\r\ndata: abc\r\ndata: def";
        let limit = frame.len();
        let chunks: &[&[u8]] = &[frame, b"\r", b"\n\r", b"\ndata: next\n\n", frame, b" "];
        let body = stream::iter(chunks.iter().copied().map(Ok))
            .chain(stream::iter([Err(io::Error::other("read after oversize"))]));
        let mut events = Vec::new();
        let error = read_sse_data_events_with_limit(
            body,
            |data| {
                events.push(data.to_owned());
                Ok(())
            },
            limit,
        )
        .await
        .unwrap_err();
        assert_eq!(events, ["abc\ndef", "next"]);
        assert_eq!(error.downcast::<SseFrameTooLarge>().unwrap().limit, limit);
    }

    #[tokio::test]
    async fn a_bom_only_first_line_does_not_reduce_the_next_frames_budget() {
        let frame = b"data: accepted";
        let chunks: &[&[u8]] = &[b"\xef", b"\xbb\xbf\r\n", frame, b"\r\n\r\n"];
        let mut events = Vec::new();
        read_sse_data_events_with_limit(
            stream::iter(chunks.iter().copied().map(Ok::<_, io::Error>)),
            |data| {
                events.push(data.to_owned());
                Ok(())
            },
            frame.len(),
        )
        .await
        .unwrap();
        assert_eq!(events, ["accepted"]);
    }
}
