use std::{cell::Cell, rc::Rc, time::Duration};

use futures::FutureExt;
use garcon_agents_common::cli_update::latest_version::{
    LatestVersionCache, LatestVersionLookup, channel_latest_version,
};
use garcon_js::clock::ManualClock;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    task::LocalSet,
};

fn version(value: Option<&str>) -> LatestVersionLookup {
    let value = value.map(str::to_owned);
    Box::new(move || async { Ok(value) }.boxed_local())
}

#[tokio::test]
async fn keeps_found_versions_for_an_hour_and_misses_for_a_minute() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let cache = LatestVersionCache::new(clock.clone());
            assert_eq!(
                cache
                    .get("found".into(), version(Some("1.0.0")), false)
                    .await
                    .as_deref(),
                Some("1.0.0")
            );
            assert_eq!(
                cache
                    .get("missing".into(), version(Some("latest")), false)
                    .await,
                None
            );
            clock.advance(59_999);
            assert_eq!(
                cache
                    .get("missing".into(), version(Some("1.0.0")), false)
                    .await,
                None
            );
            clock.advance(1);
            assert_eq!(
                cache
                    .get("missing".into(), version(Some("1.0.0")), false)
                    .await
                    .as_deref(),
                Some("1.0.0")
            );
            clock.set(3_599_999);
            assert_eq!(
                cache
                    .get("found".into(), version(Some("2.0.0")), false)
                    .await
                    .as_deref(),
                Some("1.0.0")
            );
            clock.advance(1);
            assert_eq!(
                cache
                    .get("found".into(), version(Some("2.0.0")), false)
                    .await
                    .as_deref(),
                Some("2.0.0")
            );
            assert_eq!(
                cache
                    .get("found".into(), version(Some("3.0.0")), true)
                    .await
                    .as_deref(),
                Some("3.0.0")
            );
            assert_eq!(
                cache
                    .get("stable".into(), version(Some("2.9.0")), false)
                    .await
                    .as_deref(),
                Some("2.9.0")
            );
        })
        .await;
}

#[tokio::test]
async fn starts_the_lookup_before_a_caller_can_clear_the_cache() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let started = Rc::new(Cell::new(false));
            let (release, gate) = oneshot::channel();
            let pending = cache.get(
                "key".into(),
                Box::new({
                    let started = started.clone();
                    move || {
                        async move {
                            started.set(true);
                            gate.await.unwrap();
                            Ok(Some("1.0.0".into()))
                        }
                        .boxed_local()
                    }
                }),
                false,
            );
            cache.clear();
            assert!(
                started.get(),
                "clearing the cache cannot leave a child launch queued"
            );
            release.send(()).unwrap();
            assert_eq!(pending.await.as_deref(), Some("1.0.0"));
            assert_eq!(
                cache
                    .get("key".into(), version(Some("2.0.0")), false)
                    .await
                    .as_deref(),
                Some("2.0.0")
            );
        })
        .await;
}

#[tokio::test]
async fn shares_an_immediately_failed_lookup_with_the_next_caller_in_the_same_poll() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let first = cache.get(
                "shared".into(),
                Box::new(|| async { Err("npm could not start".into()) }.boxed_local()),
                false,
            );
            let second = cache.get("shared".into(), version(Some("2.0.0")), false);
            assert_eq!(tokio::join!(first, second), (None, None));
            assert_eq!(
                cache
                    .get("shared".into(), version(Some("3.0.0")), false)
                    .await
                    .as_deref(),
                Some("3.0.0")
            );
        })
        .await;
}

#[tokio::test]
async fn shares_a_lookup_after_one_caller_leaves_and_forgets_failures() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let (release, gate) = oneshot::channel::<bool>();
            let calls = Rc::new(Cell::new(0));
            let first = cache.get(
                "key".into(),
                Box::new({
                    let calls = calls.clone();
                    move || {
                        async move {
                            calls.set(calls.get() + 1);
                            if gate.await.unwrap() {
                                Ok(Some("1.0.0".into()))
                            } else {
                                Err(std::io::Error::other("synthetic lookup failure").into())
                            }
                        }
                        .boxed_local()
                    }
                }),
                false,
            );
            drop(first);
            let other = cache.get("key".into(), version(Some("2.0.0")), false);
            let third = cache.get("key".into(), version(Some("3.0.0")), false);
            tokio::task::yield_now().await;
            assert_eq!(calls.get(), 1);
            release.send(false).unwrap();
            assert_eq!(tokio::join!(other, third), (None, None));
            assert_eq!(
                cache
                    .get("key".into(), version(Some("4.0.0")), false)
                    .await
                    .as_deref(),
                Some("4.0.0")
            );
        })
        .await;
}

#[tokio::test]
async fn shares_an_in_flight_lookup_and_forgets_one_that_throws() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let calls = Rc::new(Cell::new(0));
            let (release, gate) = oneshot::channel();
            let first = cache.get(
                "shared".into(),
                Box::new({
                    let calls = calls.clone();
                    move || {
                        async move {
                            calls.set(calls.get() + 1);
                            Ok(Some(gate.await.unwrap()))
                        }
                        .boxed_local()
                    }
                }),
                false,
            );
            let second = cache.get(
                "shared".into(),
                Box::new({
                    let calls = calls.clone();
                    move || {
                        async move {
                            calls.set(calls.get() + 1);
                            Ok(Some("2.0.0".into()))
                        }
                        .boxed_local()
                    }
                }),
                false,
            );
            release.send("1.0.0".into()).unwrap();
            let result = tokio::join!(first, second);
            assert_eq!(result, (Some("1.0.0".into()), Some("1.0.0".into())));
            assert_eq!(calls.get(), 1);
            for _ in 0..2 {
                let failed = cache
                    .get(
                        "failing".into(),
                        Box::new({
                            let calls = calls.clone();
                            move || {
                                async move {
                                    calls.set(calls.get() + 1);
                                    Err("aborted".into())
                                }
                                .boxed_local()
                            }
                        }),
                        false,
                    )
                    .await;
                assert_eq!(failed, None);
            }
            assert_eq!(calls.get(), 3);
        })
        .await;
}

#[tokio::test]
async fn keys_a_native_release_by_its_channel() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let latest = cache
                .get(
                    "https://example.test/latest".into(),
                    version(Some("2.1.300")),
                    false,
                )
                .await;
            let stable = cache
                .get(
                    "https://example.test/stable".into(),
                    version(Some("2.1.250")),
                    false,
                )
                .await;
            assert_eq!(
                [latest.as_deref(), stable.as_deref()],
                [Some("2.1.300"), Some("2.1.250")]
            );
        })
        .await;
}

#[tokio::test]
async fn gives_every_caller_sharing_a_failed_lookup_no_version() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let (release, gate) = oneshot::channel();
            let first = cache.get(
                "shared".into(),
                Box::new(move || {
                    async move {
                        gate.await.unwrap();
                        Err("npm could not start".into())
                    }
                    .boxed_local()
                }),
                false,
            );
            let second = cache.get("shared".into(), version(Some("2.0.0")), false);
            release.send(()).unwrap();
            assert_eq!(tokio::join!(first, second), (None, None));
            let calls = Rc::new(Cell::new(0));
            let resolved = cache
                .get(
                    "shared".into(),
                    Box::new({
                        let calls = calls.clone();
                        move || {
                            async move {
                                calls.set(calls.get() + 1);
                                Ok(Some("1.0.0".into()))
                            }
                            .boxed_local()
                        }
                    }),
                    false,
                )
                .await;
            assert_eq!(resolved.as_deref(), Some("1.0.0"));
            assert_eq!(calls.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn reads_a_local_release_channel_and_times_out_during_the_body() {
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (body_timeout_reached, release) = oneshot::channel();
    let server = async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let read = stream.read(&mut request).await.unwrap();
        assert!(request[..read].starts_with(b"GET /channel HTTP/1.1\r\n"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n1.2.3")
            .await
            .unwrap();
        drop(stream);
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_ne!(stream.read(&mut request).await.unwrap(), 0);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n1.2")
            .await
            .unwrap();
        release.await.unwrap();
    };
    let client = async move {
        let url = format!("http://127.0.0.1:{port}/channel");
        let parse = |body: &str| Some(body.into());
        assert_eq!(
            channel_latest_version(url.clone(), parse)()
                .await
                .unwrap()
                .as_deref(),
            Some("1.2.3")
        );
        let version =
            tokio::time::timeout(Duration::from_secs(6), channel_latest_version(url, parse)())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(version, None);
        body_timeout_reached.send(()).unwrap();
    };
    tokio::join!(server, client);
}

#[tokio::test]
async fn release_lookup_follows_a_cross_origin_redirect_with_garcon_http_policy() {
    let first = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let second = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/channel",
        first.local_addr().unwrap().port()
    );
    let location = format!(
        "http://127.0.0.1:{}/release",
        second.local_addr().unwrap().port()
    );
    let redirect = async move {
        let (mut stream, _) = first.accept().await.unwrap();
        let request = read_headers(&mut stream).await;
        assert!(request.starts_with("GET /channel HTTP/1.1\r\n"));
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    };
    let release = async move {
        let (mut stream, _) = second.accept().await.unwrap();
        let request = read_headers(&mut stream).await.to_ascii_lowercase();
        assert!(request.starts_with("get /release http/1.1\r\n"));
        assert!(request.contains("\r\nuser-agent: garcon/"));
        assert!(request.contains("\r\naccept-encoding: gzip, deflate, br, zstd\r\n"));
        assert!(!request.contains("\r\nauthorization:"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n1.2.3")
            .await
            .unwrap();
    };
    let client = async {
        let version = channel_latest_version(url, |body| Some(body.to_owned()))()
            .await
            .unwrap();
        assert_eq!(version.as_deref(), Some("1.2.3"));
    };
    tokio::time::timeout(Duration::from_secs(6), async {
        tokio::join!(redirect, release, client);
    })
    .await
    .unwrap();
}

async fn read_headers(stream: &mut tokio::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut chunk = [0; 1024];
    while !data.ends_with(b"\r\n\r\n") {
        let count = stream.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        data.extend_from_slice(&chunk[..count]);
    }
    String::from_utf8(data).unwrap()
}

#[tokio::test]
async fn a_panicking_lookup_gives_every_sharing_caller_no_version_and_is_forgotten() {
    LocalSet::new()
        .run_until(async {
            let cache = LatestVersionCache::default();
            let (release, gate) = oneshot::channel::<()>();
            let first = cache.get(
                "panicking".into(),
                Box::new(move || {
                    async move {
                        gate.await.unwrap();
                        panic!("synthetic lookup failure");
                    }
                    .boxed_local()
                }),
                false,
            );
            let second = cache.get("panicking".into(), version(Some("2.0.0")), false);
            assert!(first.ptr_eq(&second));
            release.send(()).unwrap();
            assert_eq!(tokio::join!(first, second), (None, None));
            let next = cache.get("panicking".into(), version(Some("1.2.3")), false);
            assert_eq!(next.await, Some("1.2.3".into()));
        })
        .await;
}

/// A clock that panics on its `panic_on`th reading only.
struct PanicsOnReading {
    readings: Cell<u32>,
    panic_on: u32,
}

impl garcon_js::clock::Clock for PanicsOnReading {
    fn now_ms(&self) -> i64 {
        self.readings.set(self.readings.get() + 1);
        if self.readings.get() == self.panic_on {
            panic!("synthetic clock failure");
        }
        0
    }
}

#[tokio::test]
async fn a_clock_that_panics_while_recording_an_expiry_forgets_the_entry() {
    LocalSet::new()
        .run_until(async {
            // The second caller's freshness check is the first reading; the
            // shared lookup's expiry is the second.
            let clock = Rc::new(PanicsOnReading {
                readings: Cell::new(0),
                panic_on: 2,
            });
            let cache = LatestVersionCache::new(clock.clone());
            let calls = Rc::new(Cell::new(0));
            let counted = |calls: Rc<Cell<u32>>, value: &'static str| -> LatestVersionLookup {
                Box::new(move || {
                    async move {
                        calls.set(calls.get() + 1);
                        Ok(Some(value.to_owned()))
                    }
                    .boxed_local()
                })
            };
            let first = cache.get("clock".into(), counted(calls.clone(), "1.0.0"), false);
            let second = cache.get("clock".into(), counted(calls.clone(), "2.0.0"), false);
            assert!(first.ptr_eq(&second));
            assert_eq!(tokio::join!(first, second), (None, None));
            assert_eq!(clock.readings.get(), 2);
            let next = cache.get("clock".into(), counted(calls.clone(), "1.2.3"), false);
            assert_eq!(next.await, Some("1.2.3".into()));
            assert_eq!(calls.get(), 2);
        })
        .await;
}
