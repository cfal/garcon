use std::pin::pin;

use garcon_http::{
    http_route_types::{HttpRouteContext, Route, RouteBody},
    listener::{HttpRequest, RequestBody},
};
use url::Url;

use super::{http_runs::request_response_at, *};

#[tokio::test]
async fn tlv5_l09_03_only_mounted_newest_activation_reads_dispatch_native_activity() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.publish("Synthetic already committed reply");
            f.provider.native_at.set(Some(AT));
            let pages = format!("/fixture/api/v1/chats/messages?chatId={CHAT}");
            let anchor = "/fixture/api/v1/chats/combined-messages";
            for (method, path, request, status) in [
                ("GET", pages.clone(), String::new(), 200),
                (
                    "GET",
                    format!("{pages}&beforeOrdinal=2&transcriptViewId={}", f.view),
                    String::new(),
                    200,
                ),
                (
                    "GET",
                    format!("{pages}&beforeOrdinal=2&transcriptViewId={}&purpose=activation", f.view),
                    String::new(),
                    400,
                ),
                (
                    "GET",
                    format!("{pages}&transcriptViewId=aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa&purpose=activation"),
                    String::new(),
                    409,
                ),
                (
                    "POST",
                    anchor.into(),
                    json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":1}).to_string(),
                    200,
                ),
            ] {
                let (actual, _, body) = request_response_at(&f.controller, method, &path, &request).await;
                assert_eq!(actual, status, "{method} {path}: {body}");
                tokio::task::yield_now().await;
                assert!(f.provider.probed.notified().now_or_never().is_none(), "{path} scheduled a probe");
            }

            let (status, _, body) = request_response_at(
                &f.controller, "GET", &format!("{pages}&purpose=activation"), "",
            ).await;
            assert_eq!(status, 200, "{body}");
            timeout(WAIT, f.provider.probed.notified()).await.unwrap();
            let (status, _, body) = request_response_at(
                &f.controller,
                "POST",
                anchor,
                &json!({"chatId":CHAT,"direction":"backward","anchorsRemaining":1,"purpose":"activation"}).to_string(),
            ).await;
            assert_eq!(status, 200, "{body}");
            timeout(WAIT, f.provider.probed.notified()).await.unwrap();
            f.close().await;
        })
        .await;
}

async fn append_row(f: &Fixture, view: &TranscriptViewId) -> (u16, Value) {
    const ROWS: &str = "/api/v1/chats/rows";
    let url = Url::parse(&format!("http://localhost{ROWS}")).unwrap();
    let body = json!({
        "chatId": CHAT,
        "transcriptViewId": view,
        "clientRequestId": "synthetic-row-request",
        "clientMessageId": "synthetic-row-message",
        "presentation": { "style": "info" },
        "format": "markdown",
        "disclosure": "collapsed",
        "content": "Synthetic competing row",
    });
    let mut request = HttpRequest::new(RequestBody::buffered_for_test(
        serde_json::to_vec(&body).unwrap().into(),
        CancellationToken::new(),
    ));
    *request.method_mut() = "POST".parse().unwrap();
    *request.uri_mut() = url.as_str().parse().unwrap();
    request
        .headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let Route::Ported { handler, .. } = &f.controller.chats().routes[ROWS][request.method()] else {
        panic!("expected a native chat row route");
    };
    let reply = handler(
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON row reply");
    };
    (
        reply.status().as_u16(),
        garcon_js::json::from_slice(body.as_ref()).unwrap(),
    )
}

#[tokio::test]
async fn tlv5_chat_row_04_the_mounted_append_waits_for_reload_and_refuses_its_old_view() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.publish("Synthetic stored reply before Reload");
            *f.provider.history.borrow_mut() = vec![imported(
                "assistant-message",
                AT,
                "Synthetic replacement reply",
            )];
            let before = f.store.current_rows(CHAT).unwrap();
            let (entered, importing) = oneshot::channel();
            let (release, permitted) = oneshot::channel();
            f.provider.import_barrier.set(Some((entered, permitted)));
            let reload = f.reload();
            let replacing = tokio::task::spawn_local(async move {
                reload
                    .reload(CHAT, TranscriptReloadOptions::default())
                    .await
            });
            timeout(WAIT, importing).await.unwrap().unwrap();

            let next_view = {
                let mut append = pin!(append_row(&f, &f.view));
                // The mounted route reads an already-buffered body and then waits at the held mutation lock.
                assert!(append.as_mut().now_or_never().is_none());
                assert_eq!(f.store.current_rows(CHAT).unwrap(), before);
                release.send(()).unwrap();
                let next = timeout(WAIT, replacing)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .view_id;
                assert_ne!(next, f.view);
                let (status, refusal) = timeout(WAIT, append).await.unwrap();
                assert_eq!(status, 409, "{refusal}");
                assert_eq!(refusal["errorCode"], "STALE_TRANSCRIPT_VIEW");
                assert!(
                    f.store
                        .find_submission_row(CHAT, &next, "synthetic-row-message")
                        .unwrap()
                        .is_none()
                );
                next
            };
            let (status, body) = append_row(&f, &next_view).await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["status"], "appended");
            let stored = f
                .store
                .find_submission_row(CHAT, &next_view, "synthetic-row-message")
                .unwrap()
                .unwrap();
            assert_eq!(body["ordinal"], stored.ordinal);
            f.close().await;
        })
        .await;
}
