//! Load generator for comparing the native Garcon server with the TypeScript
//! original. Each worker holds one keep-alive connection and issues requests
//! back to back for the run's duration; latencies go into one histogram. The
//! result is one JSON object on stdout. See docs/rust/BENCHMARKS.md.
//!
//! Usage:
//!   garcon-bench http <url> [--header 'Name: value']... [--concurrency N] [--seconds S] [--warmup S]
//!   garcon-bench ws <url> [--protocol P]... [--concurrency N] [--seconds S] [--warmup S]

use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use hdrhistogram::Histogram;
use http_body_util::{BodyExt, Empty};
use hyper::Request;
use hyper::header::{HeaderName, HeaderValue};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Clone, Copy)]
enum Mode {
    Http,
    WebSocket,
}

struct Options {
    mode: Mode,
    url: String,
    headers: Vec<(HeaderName, HeaderValue)>,
    protocols: Vec<String>,
    concurrency: usize,
    seconds: f64,
    warmup: f64,
}

#[derive(Default)]
struct WorkerResult {
    latencies: Vec<u64>,
    errors: u64,
    bytes: u64,
}

fn parse_options() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mode = match args.next().as_deref() {
        Some("http") => Mode::Http,
        Some("ws") => Mode::WebSocket,
        _ => return Err("the mode must be http or ws".to_string()),
    };
    let url = args.next().ok_or("missing url")?;
    let mut options = Options {
        mode,
        url,
        headers: Vec::new(),
        protocols: Vec::new(),
        concurrency: 1,
        seconds: 5.0,
        warmup: 1.0,
    };
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--header" => {
                let (name, value) = value.split_once(':').ok_or("headers are 'Name: value'")?;
                options.headers.push((
                    HeaderName::from_bytes(name.trim().as_bytes())
                        .map_err(|error| error.to_string())?,
                    HeaderValue::from_str(value.trim()).map_err(|error| error.to_string())?,
                ));
            }
            "--protocol" => options.protocols.push(value),
            "--concurrency" => {
                options.concurrency = value.parse().map_err(|_| "invalid --concurrency")?
            }
            "--seconds" => options.seconds = value.parse().map_err(|_| "invalid --seconds")?,
            "--warmup" => options.warmup = value.parse().map_err(|_| "invalid --warmup")?,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    if options.concurrency == 0
        || !options.seconds.is_finite()
        || options.seconds <= 0.0
        || !options.warmup.is_finite()
        || options.warmup < 0.0
    {
        return Err("expected positive clients and sample seconds, and nonnegative warm-up".into());
    }
    Ok(options)
}

async fn http_worker(options: &Options, measure_from: Instant, end: Instant) -> WorkerResult {
    let mut result = WorkerResult::default();
    let Ok(uri) = options.url.parse::<hyper::Uri>() else {
        return result;
    };
    let Some(authority) = uri.authority() else {
        return result;
    };
    let Ok(stream) = TcpStream::connect(authority.as_str()).await else {
        result.errors += 1;
        return result;
    };
    let _ = stream.set_nodelay(true);
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    else {
        result.errors += 1;
        return result;
    };
    tokio::spawn(connection);
    let path = uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/")
        .to_string();
    while Instant::now() < end {
        // INFALLIBLE: path and authority come from the parsed HTTP URI.
        let mut request = Request::get(path.as_str())
            .header(hyper::header::HOST, authority.as_str())
            .body(Empty::<Bytes>::new())
            .expect("the parsed request is valid");
        for (name, value) in &options.headers {
            request.headers_mut().insert(name.clone(), value.clone());
        }
        let sent = Instant::now();
        let outcome = match sender.send_request(request).await {
            Ok(response) if response.status().is_success() => {
                let mut body = response.into_body();
                let mut bytes = 0;
                let mut complete = true;
                while let Some(frame) = body.frame().await {
                    match frame {
                        Ok(frame) => {
                            if let Some(data) = frame.data_ref() {
                                bytes += data.len() as u64;
                            }
                        }
                        Err(_) => {
                            complete = false;
                            break;
                        }
                    }
                }
                complete.then_some(bytes)
            }
            _ => None,
        };
        let elapsed = sent.elapsed().as_micros() as u64;
        let measured = sent >= measure_from;
        let Some(bytes) = outcome else {
            result.errors += 1;
            break;
        };
        if measured && Instant::now() <= end {
            result.latencies.push(elapsed);
            result.bytes += bytes;
        }
    }
    result
}

#[expect(
    clippy::disallowed_methods,
    reason = "The standalone load generator parses only pong correlation fields"
)]
async fn ws_worker(
    options: &Options,
    worker: usize,
    measure_from: Instant,
    end: Instant,
) -> WorkerResult {
    let mut result = WorkerResult::default();
    let Ok(mut request) = options.url.as_str().into_client_request() else {
        return result;
    };
    if !options.protocols.is_empty() {
        let Ok(protocols) = HeaderValue::from_str(&options.protocols.join(", ")) else {
            return result;
        };
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", protocols);
    }
    let Ok((mut socket, _)) =
        tokio_tungstenite::connect_async_with_config(request, None, true).await
    else {
        result.errors += 1;
        return result;
    };
    let mut sequence = 0u64;
    while Instant::now() < end {
        sequence += 1;
        let id = format!("bench-{worker}-{sequence}");
        let ping = serde_json::json!({ "type": "ws-ping", "clientRequestId": id, "sentAt": 1 })
            .to_string();
        let sent = Instant::now();
        if socket.send(Message::text(ping)).await.is_err() {
            result.errors += 1;
            break;
        }
        // Skips broadcasts until the reply to this ping arrives.
        let mut replied = false;
        while let Some(Ok(message)) = socket.next().await {
            if let Message::Text(text) = message
                && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
                && value["type"] == "ws-pong"
                && value["clientRequestId"] == id
            {
                if sent >= measure_from && Instant::now() <= end {
                    result.bytes += text.len() as u64;
                    result.latencies.push(sent.elapsed().as_micros() as u64);
                }
                replied = true;
                break;
            }
        }
        if !replied {
            result.errors += 1;
            break;
        }
    }
    let _ = socket.close(None).await;
    result
}

#[tokio::main]
async fn main() {
    let options = match parse_options() {
        Ok(options) => std::sync::Arc::new(options),
        Err(error) => {
            eprintln!("garcon-bench: {error}");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let measure_from = start + Duration::from_secs_f64(options.warmup);
    let end = measure_from + Duration::from_secs_f64(options.seconds);
    let workers: Vec<_> = (0..options.concurrency)
        .map(|worker| {
            let options = options.clone();
            tokio::spawn(async move {
                match options.mode {
                    Mode::WebSocket => ws_worker(&options, worker, measure_from, end).await,
                    Mode::Http => http_worker(&options, measure_from, end).await,
                }
            })
        })
        .collect();
    tokio::time::sleep_until(measure_from.into()).await;
    eprintln!("sample-start");
    tokio::time::sleep_until(end.into()).await;
    eprintln!("sample-end");
    // INFALLIBLE: three significant digits are within the supported range of zero to five.
    let mut histogram = Histogram::<u64>::new(3).expect("three significant figures are supported");
    let (mut errors, mut bytes) = (0, 0);
    for worker in workers {
        let Ok(result) = worker.await else {
            errors += 1;
            continue;
        };
        errors += result.errors;
        bytes += result.bytes;
        for latency in result.latencies {
            let _ = histogram.record(latency.max(1));
        }
    }
    println!(
        "{}",
        serde_json::json!({
            "requests": histogram.len(),
            "errors": errors,
            "seconds": options.seconds,
            "requestsPerSecond": histogram.len() as f64 / options.seconds,
            "megabytesPerSecond": bytes as f64 / options.seconds / 1e6,
            "p50Micros": histogram.value_at_quantile(0.5),
            "p90Micros": histogram.value_at_quantile(0.9),
            "p99Micros": histogram.value_at_quantile(0.99),
            "maxMicros": histogram.max(),
        })
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn malformed_worker_inputs_return_an_empty_result_without_panicking() {
        let mut options = Options {
            mode: Mode::Http,
            url: "invalid url".into(),
            headers: vec![],
            protocols: vec![],
            concurrency: 1,
            seconds: 0.0,
            warmup: 0.0,
        };
        let now = Instant::now();
        for url in ["invalid url", "/"] {
            options.url = url.into();
            let result = http_worker(&options, now, now).await;
            assert!(result.latencies.is_empty());
            assert_eq!(result.errors, 0);
        }
        options.url = "invalid url".into();
        let result = ws_worker(&options, 0, now, now).await;
        assert!(result.latencies.is_empty());
        assert_eq!(result.errors, 0);

        options.url = "ws://localhost".into();
        options.protocols.push("invalid\nheader".into());
        let result = ws_worker(&options, 0, now, now).await;
        assert!(result.latencies.is_empty());
        assert_eq!(result.errors, 0);
    }
}
