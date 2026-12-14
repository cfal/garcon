use std::{
    convert::Infallible,
    io::{self, Write},
    path::Path,
    sync::Arc,
};

use bytes::Bytes;
use flate2::{Compress, Compression, FlushCompress, Status};
use futures::{StreamExt, TryStreamExt, stream};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::Frame;
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, SeekFrom},
};
use tokio_util::io::ReaderStream;

use crate::compression::Encoding;

const FILE_CHUNK_BYTES: usize = 64 * 1024;

pub(crate) type HttpResponseBody = UnsyncBoxBody<Bytes, io::Error>;

pub fn buffered_body(bytes: Bytes) -> HttpResponseBody {
    Full::new(bytes)
        .map_err(|never: Infallible| match never {})
        .boxed_unsync()
}

#[derive(Clone)]
pub(crate) struct ArchiveSpan {
    pub file: Arc<std::fs::File>,
    pub offset: u64,
    pub length: u64,
}

impl ArchiveSpan {
    pub(crate) async fn read(&self, start: u64, length: u64) -> io::Result<Bytes> {
        let file = self.file.clone();
        let offset = self.offset + start;
        tokio::task::spawn_blocking(move || {
            let mut bytes = vec![0; usize::try_from(length).map_err(io::Error::other)?];
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileExt;
                file.read_exact_at(&mut bytes, offset)?;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::FileExt;
                let mut filled = 0;
                while filled < bytes.len() {
                    let count = file.seek_read(&mut bytes[filled..], offset + filled as u64)?;
                    if count == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    filled += count;
                }
            }
            Ok(Bytes::from(bytes))
        })
        .await?
    }
}

enum Source {
    Disk(File),
    Archive(ArchiveSpan),
}

pub struct FileResponseBody {
    source: Source,
    length: u64,
}

impl FileResponseBody {
    pub async fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path).await?;
        let metadata = file.metadata().await?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a regular file",
            ));
        }
        file.set_max_buf_size(FILE_CHUNK_BYTES);
        Ok(Self {
            source: Source::Disk(file),
            length: metadata.len(),
        })
    }

    pub(crate) fn archive(span: ArchiveSpan) -> Self {
        Self {
            length: span.length,
            source: Source::Archive(span),
        }
    }

    pub fn len(&self) -> u64 {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub(crate) async fn into_body(
        self,
        start: u64,
        length: u64,
        encoding: Option<Encoding>,
    ) -> io::Result<HttpResponseBody> {
        let reader: std::pin::Pin<Box<dyn AsyncRead + Send>> = match self.source {
            Source::Disk(mut file) => {
                if start != 0 {
                    file.seek(SeekFrom::Start(start)).await?;
                }
                Box::pin(file.take(length))
            }
            Source::Archive(span) => {
                if start > span.length || length > span.length - start {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let chunks = stream::try_unfold(
                    (span, start, length),
                    |(span, start, remaining)| async move {
                        if remaining == 0 {
                            return Ok::<_, io::Error>(None);
                        }
                        let count = remaining.min(FILE_CHUNK_BYTES as u64);
                        let bytes = span.read(start, count).await?;
                        Ok(Some((bytes, (span, start + count, remaining - count))))
                    },
                );
                Box::pin(tokio_util::io::StreamReader::new(chunks))
            }
        };
        Ok(match encoding {
            Some(encoding) => compressed_body(reader, encoding),
            None => stream_body(reader),
        })
    }
}

enum FileEncoder {
    Deflate(Compress),
    Zstd(zstd::stream::write::Encoder<'static, Vec<u8>>),
}

impl FileEncoder {
    fn new(encoding: Encoding) -> io::Result<Self> {
        let level = Compression::default();
        Ok(match encoding {
            Encoding::Gzip => Self::Deflate(Compress::new_gzip(level, 15)),
            Encoding::Deflate => Self::Deflate(Compress::new(level, true)),
            Encoding::Zstd => Self::Zstd(zstd::stream::write::Encoder::new(Vec::new(), 0)?),
        })
    }

    fn encode(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        match self {
            Self::Deflate(encoder) => deflate(encoder, input, FlushCompress::None),
            Self::Zstd(encoder) => {
                encoder.write_all(input)?;
                Ok(std::mem::take(encoder.get_mut()))
            }
        }
    }

    fn finish(self) -> io::Result<Vec<u8>> {
        match self {
            Self::Deflate(mut encoder) => deflate(&mut encoder, &[], FlushCompress::Finish),
            Self::Zstd(encoder) => encoder.finish(),
        }
    }
}

fn deflate(encoder: &mut Compress, input: &[u8], flush: FlushCompress) -> io::Result<Vec<u8>> {
    let start = encoder.total_in();
    let mut output = Vec::new();
    loop {
        output.reserve(FILE_CHUNK_BYTES);
        let consumed = (encoder.total_in() - start) as usize;
        let status = encoder.compress_vec(&input[consumed..], &mut output, flush)?;
        if status == Status::StreamEnd
            || (flush == FlushCompress::None && encoder.total_in() - start == input.len() as u64)
        {
            return Ok(output);
        }
    }
}

fn compressed_body(
    reader: impl AsyncRead + Send + Unpin + 'static,
    encoding: Encoding,
) -> HttpResponseBody {
    let reader = ReaderStream::with_capacity(reader, FILE_CHUNK_BYTES);
    let chunks = stream::try_unfold(Some((reader, None)), move |state| async move {
        let Some((mut reader, mut encoder)) = state else {
            return Ok(None);
        };
        loop {
            let input = reader.next().await.transpose()?;
            let (next, output) = tokio::task::spawn_blocking(move || {
                let mut encoder = match encoder {
                    Some(encoder) => encoder,
                    None => FileEncoder::new(encoding)?,
                };
                if let Some(input) = input {
                    let output = encoder.encode(&input)?;
                    Ok::<_, io::Error>((Some(encoder), output))
                } else {
                    Ok((None, encoder.finish()?))
                }
            })
            .await??;
            match next {
                Some(next) if output.is_empty() => encoder = Some(next),
                next => {
                    let chunk = (!output.is_empty())
                        .then(|| (Bytes::from(output), next.map(|next| (reader, Some(next)))));
                    return Ok(chunk);
                }
            }
        }
    });
    StreamBody::new(chunks.map_ok(Frame::data)).boxed_unsync()
}

fn stream_body(reader: impl AsyncRead + Send + 'static) -> HttpResponseBody {
    StreamBody::new(ReaderStream::with_capacity(reader, FILE_CHUNK_BYTES).map_ok(Frame::data))
        .boxed_unsync()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Response;
    use std::{
        cell::Cell,
        net::SocketAddr,
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        task::{Context, Poll},
        time::Duration,
    };
    use tokio::{
        io::{AsyncWriteExt, ReadBuf},
        net::TcpStream,
        sync::oneshot,
        task::LocalSet,
    };
    use tokio_util::sync::CancellationToken;

    use crate::listener::Listener;

    #[tokio::test]
    async fn reads_only_the_selected_span_on_demand_and_releases_it_at_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("span.txt");
        tokio::fs::write(&path, b"0123456789").await.unwrap();
        let file = FileResponseBody::open(&path).await.unwrap();
        let Source::Disk(handle) = &file.source else {
            panic!("expected a disk file");
        };
        let mut shared_cursor = handle.try_clone().await.unwrap();
        let mut body = file.into_body(4, 3, None).await.unwrap();
        assert_eq!(
            shared_cursor.stream_position().await.unwrap(),
            4,
            "the body has not read yet"
        );
        let mut writer = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .await
            .unwrap();
        writer.seek(SeekFrom::Start(4)).await.unwrap();
        writer.write_all(b"xyz").await.unwrap();
        writer.flush().await.unwrap();
        assert_eq!(
            body.frame().await.unwrap().unwrap().into_data().unwrap(),
            "xyz"
        );
        assert!(body.frame().await.is_none());
        assert_eq!(
            shared_cursor.stream_position().await.unwrap(),
            7,
            "nothing after the range was read"
        );
    }

    #[test]
    fn streaming_compression_does_not_run_on_the_current_thread() {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let release = crate::asset_cache::occupy_only_blocking_thread().await;
                static INPUT: [u8; FILE_CHUNK_BYTES * 2] = [b'a'; FILE_CHUNK_BYTES * 2];
                let mut body = compressed_body(&INPUT[..], Encoding::Gzip);
                let mut first = std::pin::pin!(body.frame());
                assert!(futures::poll!(first.as_mut()).is_pending());
                tokio::spawn(async {}).await.unwrap();
                drop(release);
                assert!(first.await.unwrap().unwrap().is_data());
            });
    }

    #[tokio::test]
    async fn every_streaming_encoding_preserves_the_selected_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("span.txt");
        let bytes: Vec<_> = (0..(FILE_CHUNK_BYTES * 3))
            .map(|index| (index.wrapping_mul(137) ^ (index >> 6)) as u8)
            .collect();
        tokio::fs::write(&path, &bytes).await.unwrap();
        for encoding in [Encoding::Gzip, Encoding::Deflate, Encoding::Zstd] {
            let body = FileResponseBody::open(&path)
                .await
                .unwrap()
                .into_body(1, (bytes.len() - 2) as u64, Some(encoding))
                .await
                .unwrap();
            let encoded = body.collect().await.unwrap().to_bytes();
            assert_eq!(
                encoding.decode(&encoded).unwrap(),
                &bytes[1..bytes.len() - 1]
            );
        }
    }

    struct ObservedReader {
        reads: Arc<AtomicU32>,
        dropped: Option<oneshot::Sender<()>>,
        remaining: u64,
    }

    impl AsyncRead for ObservedReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            static DATA: [u8; FILE_CHUNK_BYTES] = [b'a'; FILE_CHUNK_BYTES];
            let count = buf.remaining().min(self.remaining as usize).min(DATA.len());
            if count != 0 {
                self.reads.fetch_add(1, Ordering::Relaxed);
                self.remaining -= count as u64;
                buf.put_slice(&DATA[..count]);
            }
            Poll::Ready(Ok(()))
        }
    }

    impl Drop for ObservedReader {
        fn drop(&mut self) {
            if let Some(dropped) = self.dropped.take() {
                let _ = dropped.send(());
            }
        }
    }

    #[tokio::test]
    async fn pulls_only_on_demand_and_forwards_consumer_cancellation() {
        let (dropped, mut stopped) = oneshot::channel();
        let reads = Arc::new(AtomicU32::new(0));
        let mut body = stream_body(ObservedReader {
            reads: reads.clone(),
            dropped: Some(dropped),
            remaining: (FILE_CHUNK_BYTES * 2) as u64,
        });
        assert_eq!(reads.load(Ordering::Relaxed), 0);

        let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(first.len(), FILE_CHUNK_BYTES);
        assert_eq!(reads.load(Ordering::Relaxed), 1);

        drop(body);
        stopped.try_recv().unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_stalled_client_does_not_drain_the_source_and_disconnect_drops_it() {
        LocalSet::new().run_until(async {
            const TOTAL_CHUNKS: u32 = 1024;
            let listener = Listener::bind("0.0.0.0", 0, 1024, std::time::Duration::ZERO).await.unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
            let shutdown = CancellationToken::new();
            let (dropped, stopped) = oneshot::channel();
            let dropped = Cell::new(Some(dropped));
            let reads = Arc::new(AtomicU32::new(0));
            let body_reads = reads.clone();
            let listener = tokio::task::spawn_local(listener.serve(move |req, _| {
                let body = if req.uri().path() == "/health" {
                    buffered_body(Bytes::from_static(b"ok"))
                } else {
                    stream_body(ObservedReader {
                        reads: body_reads.clone(), dropped: dropped.take(),
                        remaining: u64::from(TOTAL_CHUNKS) * FILE_CHUNK_BYTES as u64,
                    })
                };
                async move { Response::new(body) }
            }, shutdown.clone()));
            let open = |path| async move {
                let mut client = TcpStream::connect(addr).await.unwrap();
                client.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                client
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut stalled = open("/stream").await;
                let mut prefix = [0; 512];
                assert!(stalled.read(&mut prefix).await.unwrap() > 0);
                let mut health = open("/health").await;
                let mut output = String::new();
                health.read_to_string(&mut output).await.unwrap();
                assert!(output.ends_with("\r\n\r\nok"), "{output}");
                assert!(reads.load(Ordering::Relaxed) < TOTAL_CHUNKS, "read the entire stream before the client demanded it");
                drop(stalled);
                stopped.await.unwrap();
            }).await.unwrap();
            shutdown.cancel();
            listener.await.unwrap();
        }).await;
    }
}
