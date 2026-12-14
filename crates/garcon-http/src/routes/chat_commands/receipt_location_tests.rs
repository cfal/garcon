use garcon_contract::chat_id::ChatId;
use http::Request;
use tokio_util::sync::CancellationToken;
use url::{Position, Url};

use crate::{
    listener::{HttpRequest, RequestBody},
    route_request::{ForwardedCall, RouteRequest},
};

use super::*;

const CHAT: &str = "1111111111111111";

fn url_join_form(mut url: Url, request_path: &str, chat_id: &ChatId, turn_id: &str) -> String {
    url.set_path(request_path);
    let mut receipt = url.join("turn-receipt").unwrap();
    receipt
        .query_pairs_mut()
        .append_pair("chatId", chat_id.as_str())
        .append_pair("turnId", turn_id);
    receipt[Position::BeforePath..].to_owned()
}

fn post(uri: &str) -> HttpRequest {
    Request::post(uri)
        .body(RequestBody::new(
            http_body_util::Full::new(Vec::new().into()),
            CancellationToken::new(),
        ))
        .unwrap()
}

struct Surface {
    name: &'static str,
    request: RouteRequest,
    old_url: Url,
    old_request_path: String,
}

fn browser_with_base_path(template: &str) -> Surface {
    let request = post(&format!("/mounted{template}?ignored=1"));
    let old_request_path = request.uri().path().to_owned();
    let old_url = Url::parse(&format!("http://127.0.0.1:4000{template}?ignored=1")).unwrap();
    Surface {
        name: "browser with a base path",
        request: RouteRequest::http(request, old_url.clone()),
        old_url,
        old_request_path,
    }
}

fn private_listener(template: &str) -> Surface {
    let request = post(template);
    let old_request_path = request.uri().path().to_owned();
    let old_url = Url::parse(&format!("http://localhost{template}")).unwrap();
    Surface {
        name: "private listener",
        request: RouteRequest::http(request, old_url.clone()),
        old_url,
        old_request_path,
    }
}

fn forwarded(template: &str) -> Surface {
    let synthetic = post(&format!("http://controller.invalid{template}"));
    let old_request_path = synthetic.uri().path().to_owned();
    let old_url = Url::parse(&format!("http://controller.invalid{template}")).unwrap();
    Surface {
        name: "forwarded",
        request: RouteRequest::forwarded(ForwardedCall {
            path: template.into(),
            query: Vec::new(),
            body: Default::default(),
            signal: CancellationToken::new(),
        }),
        old_url,
        old_request_path,
    }
}

#[test]
fn receipt_location_matches_the_url_join_form() {
    let chat = ChatId::parse_str(CHAT).unwrap();
    let turns = [
        "turn-1",
        "turn 1",
        "turn+1&chatId=other#fragment",
        "100%/../?",
        "synthetic-\u{e9}-\u{1f600}",
        "",
    ];
    for template in ["/api/v1/chats/start", "/api/v1/chats/run"] {
        for surface in [
            browser_with_base_path(template),
            private_listener(template),
            forwarded(template),
        ] {
            for turn in turns {
                let location =
                    receipt_location(surface.request.addressed_path(), &chat, turn).unwrap();
                assert_eq!(
                    location.to_str().unwrap(),
                    url_join_form(
                        surface.old_url.clone(),
                        &surface.old_request_path,
                        &chat,
                        turn
                    ),
                    "{} {template} {turn:?}",
                    surface.name
                );
            }
        }
    }
    let browser = browser_with_base_path("/api/v1/chats/run");
    assert_eq!(
        receipt_location(browser.request.addressed_path(), &chat, "turn 1").unwrap(),
        "/mounted/api/v1/chats/turn-receipt?chatId=1111111111111111&turnId=turn+1"
    );
    let call = forwarded("/api/v1/chats/start");
    assert_eq!(
        receipt_location(call.request.addressed_path(), &chat, "turn-1").unwrap(),
        "/api/v1/chats/turn-receipt?chatId=1111111111111111&turnId=turn-1"
    );
}
