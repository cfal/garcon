use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::*;

const LIMIT: Duration = Duration::from_secs(5);

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (listener, origin)
}

async fn request_line(socket: &mut TcpStream) -> String {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    loop {
        let mut field = String::new();
        if reader.read_line(&mut field).await.unwrap() == 0 || field == "\r\n" {
            break;
        }
    }
    line.trim_end().to_owned()
}

async fn accept_request(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = tokio::time::timeout(LIMIT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let line = request_line(&mut socket).await;
    (socket, line)
}

async fn respond(socket: &mut TcpStream, head: &str, body: &[u8]) {
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    socket.flush().await.unwrap();
}

fn provider_client(proxy: ProviderProxy) -> Client {
    create_client(redirect_policy(), move |url| proxy.for_url(url)).unwrap()
}

fn direct_client() -> Client {
    provider_client(ProviderProxy::from_lookup(|_| None))
}

async fn get(client: &Client, url: &str) -> ExecutorResult<Response> {
    tokio::time::timeout(LIMIT, client.get(url).send())
        .await
        .expect("the request must settle")
        .map_err(client_error)
}

#[tokio::test]
async fn refuses_a_redirect_to_another_origin_without_contacting_it() {
    let (provider, origin) = listen().await;
    let (elsewhere, other) = listen().await;
    let server = tokio::spawn({
        let other = other.clone();
        async move {
            let (mut socket, line) = accept_request(&provider).await;
            respond(
                &mut socket,
                &format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: {other}/moved\r\nContent-Length: 0\r\n\r\n"
                ),
                b"",
            )
            .await;
            line
        }
    });

    let error = get(&direct_client(), &format!("{origin}/start"))
        .await
        .unwrap_err();

    assert_eq!(server.await.unwrap(), "GET /start HTTP/1.1");
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
    assert_eq!(
        error.message,
        format!("Provider endpoint redirected to another origin: {origin} to {other}.")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), elsewhere.accept())
            .await
            .is_err(),
        "the redirect target must not be contacted"
    );
}

#[tokio::test]
async fn follows_a_redirect_within_the_same_origin() {
    let (provider, origin) = listen().await;
    let server = tokio::spawn(async move {
        let (mut socket, first) = accept_request(&provider).await;
        respond(
            &mut socket,
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: /moved\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            b"",
        )
        .await;
        drop(socket);
        let (mut socket, second) = accept_request(&provider).await;
        respond(
            &mut socket,
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
            b"moved",
        )
        .await;
        (first, second)
    });

    let response = get(&direct_client(), &format!("{origin}/start"))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(text_body(response).await.unwrap(), "moved");
    assert_eq!(
        server.await.unwrap(),
        ("GET /start HTTP/1.1".into(), "GET /moved HTTP/1.1".into())
    );
}

#[tokio::test]
async fn routes_through_the_environment_proxy_unless_the_host_is_bypassed() {
    let (proxy, proxy_origin) = listen().await;
    let (provider, origin) = listen().await;
    let (bypassed, bypassed_origin) = listen().await;
    let bypassed_address = bypassed.local_addr().unwrap().to_string();
    let client = provider_client(ProviderProxy::from_lookup(move |key| match key {
        "HTTP_PROXY" => Some(proxy_origin.clone()),
        "NO_PROXY" => Some(bypassed_address.clone()),
        _ => None,
    }));
    let server = tokio::spawn(async move {
        let (mut socket, line) = accept_request(&proxy).await;
        respond(
            &mut socket,
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\n",
            b"proxied",
        )
        .await;
        line
    });
    let response = get(&client, &format!("{origin}/v1/models")).await.unwrap();
    assert_eq!(text_body(response).await.unwrap(), "proxied");
    assert_eq!(
        server.await.unwrap(),
        format!("GET {origin}/v1/models HTTP/1.1")
    );

    drop(provider);
    let server = tokio::spawn(async move {
        let (mut socket, line) = accept_request(&bypassed).await;
        respond(
            &mut socket,
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n",
            b"direct",
        )
        .await;
        line
    });
    let response = get(&client, &format!("{bypassed_origin}/v1/models"))
        .await
        .unwrap();
    assert_eq!(text_body(response).await.unwrap(), "direct");
    assert_eq!(server.await.unwrap(), "GET /v1/models HTTP/1.1");
}

#[tokio::test]
async fn cancellation_aborts_a_pending_request_and_closes_its_connection() {
    let (provider, origin) = listen().await;
    let signal = CancellationToken::new();
    let server = tokio::spawn({
        let signal = signal.clone();
        async move {
            let (mut socket, line) = accept_request(&provider).await;
            signal.cancel();
            let mut rest = Vec::new();
            tokio::time::timeout(LIMIT, socket.read_to_end(&mut rest))
                .await
                .expect("the cancelled request must close its connection")
                .unwrap();
            line
        }
    });

    let client = direct_client();
    let url = format!("{origin}/hold");
    let pending = until_done(&signal, Duration::from_secs(600), get(&client, &url));
    let error = tokio::time::timeout(LIMIT, pending)
        .await
        .expect("cancellation must end the request")
        .unwrap_err();

    assert_eq!(error.to_string(), abort_error().to_string());
    assert_eq!(server.await.unwrap(), "GET /hold HTTP/1.1");
}

#[tokio::test]
async fn an_interrupted_body_reports_a_closed_connection_but_keeps_decode_failures() {
    let (provider, origin) = listen().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = accept_request(&provider).await;
        respond(
            &mut socket,
            "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n",
            b"partial",
        )
        .await;
        drop(socket);
        let (mut socket, _) = accept_request(&provider).await;
        respond(
            &mut socket,
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 8\r\nConnection: close\r\n\r\n",
            b"not gzip",
        )
        .await;
    });
    let client = direct_client();

    let mut response = get(&client, &format!("{origin}/truncated")).await.unwrap();
    let error = loop {
        match response.chunk().await {
            Ok(Some(_)) => {}
            Ok(None) => panic!("a truncated body must not end cleanly"),
            Err(error) => break interrupted_body_error(error),
        }
    };
    assert!(error.is::<ProviderHttpError>(), "{error:?}");
    assert_eq!(
        error.to_string(),
        "ECONNRESET: The connection closed before the response was complete."
    );

    let mut response = get(&client, &format!("{origin}/compressed")).await.unwrap();
    let error = interrupted_body_error(response.chunk().await.unwrap_err());
    let error = error.downcast_ref::<reqwest::Error>().unwrap();
    assert!(error.is_decode(), "{error:?}");
    server.await.unwrap();
}

fn custom(origin: &str, bypass: &str) -> ProviderProxyPolicy {
    ProviderProxyPolicy::Custom {
        http_proxy: Some(origin.into()),
        https_proxy: Some(origin.into()),
        no_proxy: bypass.into(),
    }
}

async fn routed_get(policy: &ProviderProxyPolicy, url: &str) -> ExecutorResult<Response> {
    tokio::time::timeout(
        LIMIT,
        send_with_proxy(policy, Method::GET, url, HeaderMap::new(), None),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn alternates_pools_and_keeps_an_evicted_stream_alive() {
    let (target, origin) = listen().await;
    let (a, first) = listen().await;
    let (b, second) = listen().await;
    let url = format!("{origin}/models");
    let absolute = format!("GET {url} HTTP/1.1");
    let first_policy = custom(&first, "");
    let second_policy = custom(&second, "");
    let empty = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    let serve = async {
        let (mut one, line) = accept_request(&a).await;
        assert_eq!(line, absolute);
        respond(&mut one, empty, b"").await;
        let (mut two, line) = accept_request(&b).await;
        assert_eq!(line, absolute);
        respond(&mut two, empty, b"").await;
        for _ in 0..2 {
            let (mut direct, line) = accept_request(&target).await;
            assert_eq!(line, "GET /models HTTP/1.1");
            respond(
                &mut direct,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                b"",
            )
            .await;
        }
        assert_eq!(request_line(&mut one).await, absolute);
        respond(
            &mut one,
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n",
            b"ab",
        )
        .await;
        assert_eq!(request_line(&mut two).await, absolute);
        respond(&mut two, empty, b"").await;
        one
    };
    let requests = async {
        let (one, two) = tokio::join!(
            routed_get(&first_policy, &url),
            routed_get(&second_policy, &url)
        );
        one.unwrap().bytes().await.unwrap();
        two.unwrap().bytes().await.unwrap();
        routed_get(&ProviderProxyPolicy::Direct, &url)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        routed_get(&custom(&first, "127.0.0.1"), &url)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let stream = routed_get(&first_policy, &url).await.unwrap();
        routed_get(&second_policy, &url)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        stream
    };
    let (mut socket, stream) = tokio::time::timeout(LIMIT, async { tokio::join!(serve, requests) })
        .await
        .unwrap();
    for index in 0..8 {
        provider_client_for(&custom(&first, &format!("skip-{index}.invalid")))
            .await
            .unwrap();
    }
    assert!(
        !CUSTOM_CLIENTS
            .lock()
            .unwrap()
            .iter()
            .any(|(policy, _)| policy == &first_policy)
    );
    socket.write_all(b"cd").await.unwrap();
    assert_eq!(stream.text().await.unwrap(), "abcd");
}

#[tokio::test]
async fn rejected_custom_tunnel_never_falls_back_to_the_origin() {
    let (target, origin) = listen().await;
    let (proxy, address) = listen().await;
    let server = async {
        let (mut socket, line) = accept_request(&proxy).await;
        assert_eq!(
            line,
            format!("CONNECT {} HTTP/1.1", target.local_addr().unwrap())
        );
        respond(
            &mut socket,
            "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
            b"",
        )
        .await;
    };
    let url = origin.replace("http:", "https:");
    let policy = custom(&address, "");
    let ((), result) = tokio::join!(server, routed_get(&policy, &url));
    assert!(result.is_err());
    assert!(
        tokio::time::timeout(Duration::from_millis(200), target.accept())
            .await
            .is_err()
    );
}
