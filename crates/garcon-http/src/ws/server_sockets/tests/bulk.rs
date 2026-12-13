use super::*;
use tokio::io::AsyncWriteExt;

async fn ticket(primary: &mut tokio::net::TcpStream, request_id: &str) -> String {
    let request = serde_json::json!({"type":"bulk-ticket-request","requestId":request_id});
    primary
        .write_all(&client_frame(1, request.to_string().as_bytes()))
        .await
        .unwrap();
    let (_, payload) = server_frame(primary).await;
    let reply: serde_json::Value = json::from_slice(&payload).unwrap();
    assert_eq!(reply["type"], "bulk-ticket");
    assert_eq!(reply["requestId"], request_id);
    reply["ticket"].as_str().unwrap().into()
}

#[tokio::test]
async fn authenticated_bulk_requires_pairing_and_revokes_with_primary() {
    LocalSet::new().run_until(async {
        let (_root, controller, _) = crate::terminal_controller::tests::stream_fixture().await;
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let handler = PrimaryHandler::new("fixture".into(),clock.clone(),crate::ws::primary::no_chat_services(), TerminalStreams::new(controller, clock), Rc::new(ActivityTracker::default()));
        let fixture = Fixture::with_primary(false,"/app",2,Rc::new(JsonFileStore::default()),Rc::new(handler)).await;
        let (auth, claims) = fixture.register().await;
        let protocols = format!("garcon-auth.{auth}, garcon-v1");
        let headers = |offer: &str| format!("{HANDSHAKE}Sec-WebSocket-Protocol: {offer}\r\nSec-WebSocket-Extensions: permessage-deflate\r\n");
        let (mut primary, head) = upgrade_wire(fixture.address,"/app/ws",&format!("{HANDSHAKE}Sec-WebSocket-Protocol: {protocols}\r\n")).await;
        assert!(head.starts_with("HTTP/1.1 101 "));
        let stale = ticket(&mut primary,"stale").await;
        let current = ticket(&mut primary,"current").await;
        for offer in [protocols.clone(),format!("{protocols}, garcon-bulk.{stale}"),format!("garcon-auth.{auth}, garcon-bulk.{current}"),format!("{protocols}, garcon-bulk.{current}, garcon-bulk.{current}")] {
            let (_, head) = upgrade_wire(fixture.address,"/app/ws/bulk",&headers(&offer)).await;
            assert!(head.starts_with("HTTP/1.1 403 "));
        }
        let offer = headers(&format!("{protocols}, garcon-bulk.{current}"));
        let (mut bulk, head) = upgrade_wire(fixture.address,"/app/ws/bulk",&offer).await;
        assert!(head.starts_with("HTTP/1.1 101 "));
        assert!(head.contains("sec-websocket-protocol: garcon-v1\r\n"));
        assert!(!head.contains("deflate") && !head.contains(&current));
        let (_, head) = upgrade_wire(fixture.address,"/app/ws/bulk",&offer).await;
        assert!(head.starts_with("HTTP/1.1 403 "));
        fixture.sockets.publish(CHAT_TOPIC,&Bytes::from_static(b"chat"));
        assert_eq!(server_frame(&mut primary).await.1,b"chat");
        let next = ticket(&mut primary,"next").await;
        assert_eq!(&server_frame(&mut bulk).await.1[..2], &1001_u16.to_be_bytes());
        let (mut replacement,head) = upgrade_wire(fixture.address,"/app/ws/bulk",&headers(&format!("{protocols}, garcon-bulk.{next}"))).await;
        assert!(head.starts_with("HTTP/1.1 101 "));
        replacement.write_all(&client_frame(9,b"ready")).await.unwrap();
        assert_eq!(server_frame(&mut replacement).await.1,b"ready");
        drop(replacement);
        let (_, payload) = server_frame(&mut primary).await;
        assert_eq!(json::from_slice::<serde_json::Value>(&payload).unwrap(), serde_json::json!({"type":"bulk-retired","requestId":"next"}));
        let last = ticket(&mut primary,"last").await;
        let (mut replacement,head) = upgrade_wire(fixture.address,"/app/ws/bulk",&headers(&format!("{protocols}, garcon-bulk.{last}"))).await;
        assert!(head.starts_with("HTTP/1.1 101 "));
        replacement.write_all(&client_frame(9,b"ready")).await.unwrap();
        assert_eq!(server_frame(&mut replacement).await.1,b"ready");
        fixture.revoke(&claims).await.unwrap();
        for stream in [&mut primary,&mut replacement] {
            assert_eq!(&server_frame(stream).await.1[..2], &4001_u16.to_be_bytes());
        }
        fixture.stop().await;
    }).await;
}
