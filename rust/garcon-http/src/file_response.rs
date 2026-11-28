//! Owns one open representation until the HTTP consumer finishes or disconnects.

use std::{convert::Infallible, io, path::Path};

use async_compression::tokio::bufread::{GzipEncoder, ZlibEncoder, ZstdEncoder};
use bytes::Bytes;
use futures::TryStreamExt;
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::Frame;
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, BufReader, SeekFrom},
};
use tokio_util::io::ReaderStream;

use crate::compression::Encoding;

const FILE_CHUNK_BYTES: usize = 64 * 1024;

pub type HttpResponseBody = UnsyncBoxBody<Bytes, io::Error>;

pub(crate) fn buffered_body(bytes: Bytes) -> HttpResponseBody {
    Full::new(bytes)
        .map_err(|never: Infallible| match never {})
        .boxed_unsync()
}

pub struct FileResponseBody {
    file: File,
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
            file,
            length: metadata.len(),
        })
    }

    pub fn len(&self) -> u64 {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub(crate) async fn into_body(
        mut self,
        start: u64,
        length: u64,
        encoding: Option<Encoding>,
    ) -> io::Result<HttpResponseBody> {
        if start != 0 {
            self.file.seek(SeekFrom::Start(start)).await?;
        }
        // Limit the reader, not just its output, so a range never reads beyond
        // the selected span. Hyper only polls it as the connection can write.
        let reader = self.file.take(length);
        Ok(match encoding {
            Some(Encoding::Gzip) => stream_body(GzipEncoder::new(BufReader::with_capacity(
                FILE_CHUNK_BYTES,
                reader,
            ))),
            Some(Encoding::Deflate) => stream_body(ZlibEncoder::new(BufReader::with_capacity(
                FILE_CHUNK_BYTES,
                reader,
            ))),
            Some(Encoding::Zstd) => stream_body(ZstdEncoder::new(BufReader::with_capacity(
                FILE_CHUNK_BYTES,
                reader,
            ))),
            None => stream_body(reader),
        })
    }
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
        let mut shared_cursor = file.file.try_clone().await.unwrap();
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
    async fn a_stalled_client_does_not_drain_the_source_and_disconnect_drops_it() {
        LocalSet::new().run_until(async {
            const TOTAL_CHUNKS: u32 = 1024;
            let listener = Listener::bind("0.0.0.0", 0, 1024, 0).await.unwrap();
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
