use super::*;
use crate::ws::primary_delivery::testing;
use garcon_contract::browser::{
    BROWSER_MAX_FRAME_BASE64_BYTES, BROWSER_MAX_ID_BYTES, BrowserFrame, BrowserPreviewHeader,
};
use garcon_stores::auth::token::VerifiedAuthClaims;

fn issued_ticket(peer: &PrimaryPeer, id: &str) -> String {
    let Some(BrowserPreviewControlServerMessage::BrowserPreviewTicket { ticket, .. }) =
        peer.issue_ticket(id)
    else {
        panic!("expected ticket")
    };
    ticket
}

#[tokio::test(start_paused = true)]
async fn revocation_discards_frames_during_final_flush() {
    let (peer, _) = testing::peer(4096);
    let ticket = issued_ticket(&peer, "request");
    let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
    let (socket, _reader) = tokio::io::duplex(1);
    let wire = BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
    peer.browser_preview.attach(wire.clone());
    wire.send_binary(bytes::Bytes::from_static(b"preview"));
    wire.close(INVALID);
    let finish = pairing.finish(wire.as_ref());
    tokio::pin!(finish);
    assert!(futures::poll!(&mut finish).is_pending());
    assert!(wire.buffered_amount() > 0);
    peer.close(EXPIRED);
    assert_eq!(wire.buffered_amount(), 0);
    finish.await;
}

#[tokio::test(start_paused = true)]
async fn partial_writes_reset_after_each_drain_across_watches() {
    use tokio::io::AsyncReadExt;
    let (peer, _) = testing::peer(1);
    let ticket = issued_ticket(&peer, "request");
    let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
    let (socket, mut reader) = tokio::io::duplex(64);
    let browser_preview =
        BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
    peer.browser_preview.attach(browser_preview.clone());
    let encode = |tab: &str, seq| {
        PreviewFrame::decode(&BrowserFrame {
            runtime_id: "runtime".into(),
            tab_id: tab.into(),
            seq,
            data_base64: "AA==".into(),
            width: 1,
            height: 1,
            viewport_width: 1.,
            viewport_height: 1.,
        })
        .unwrap()
    };
    let watches = ["one", "two"].map(|tab| {
        let latest = Rc::new(RefCell::new(Some(encode(tab, 1))));
        peer.browser_preview
            .watch(("local".into(), tab.into()), tab.into(), latest.clone());
        latest
    });
    let consume = async {
        for index in 0..6 {
            let mut header = [0; 4];
            reader.read_exact(&mut header).await.unwrap();
            assert_eq!(&header[..2], &[130, 126]);
            tokio::time::sleep(Duration::from_secs(4)).await;
            let mut bytes = vec![0; usize::from(u16::from_be_bytes([header[2], header[3]]))];
            reader.read_exact(&mut bytes).await.unwrap();
            let BrowserPreviewHeader::BrowserFrame {
                executor_id,
                runtime_id,
                tab_id,
                watch_id,
                seq,
                ..
            } = BrowserPreviewHeader::decode(&bytes).unwrap().0;
            let mut latest = watches[index % 2].borrow_mut();
            let frame = latest.as_mut().unwrap();
            assert_eq!(["one", "two"][index % 2], tab_id);
            assert_eq!(frame.seq, seq);
            *frame = encode(&tab_id, seq + 1);
            drop(latest);
            peer.browser_preview
                .ack(BrowserPreviewClientMessage::BrowserFrameAck {
                    executor_id,
                    runtime_id,
                    tab_id,
                    watch_id,
                    seq,
                });
            peer.browser_preview.offer();
        }
    };
    tokio::select! {
        () = pairing.drive(browser_preview.as_ref(),None,Duration::ZERO) => panic!("healthy child closed"),
        () = consume => (),
    }
}

#[tokio::test(start_paused = true)]
async fn static_ack_deadline_and_claims_deadline_close_only_the_child() {
    let (peer, primary) = testing::peer(256);
    let frame = BrowserFrame {
        runtime_id: "runtime".into(),
        tab_id: "tab".into(),
        seq: 1,
        data_base64: "AA==".into(),
        width: 1,
        height: 1,
        viewport_width: 1.0,
        viewport_height: 1.0,
    };
    peer.browser_preview.watch(
        ("local".into(), "tab".into()),
        "watch".into(),
        Rc::new(RefCell::new(Some(PreviewFrame::decode(&frame).unwrap()))),
    );
    for (expiry, expected) in [(None, STALLED), (Some(Duration::from_secs(1)), EXPIRED)] {
        let ticket = issued_ticket(&peer, "request");
        let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
        let (socket, _reader) = tokio::io::duplex(4096);
        let browser_preview =
            BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
        peer.browser_preview.attach(browser_preview.clone());
        let now = Instant::now();
        pairing
            .drive(
                browser_preview.as_ref(),
                expiry.map(|after| now + after),
                Duration::ZERO,
            )
            .await;
        assert_eq!(browser_preview.local_close(), Some(expected));
        assert!(now.elapsed() >= expiry.unwrap_or(ACK_TIMEOUT));
        drop(pairing);
        let deliveries = primary.deliveries.take();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(
            garcon_js::json::from_slice::<BrowserPreviewControlServerMessage>(&deliveries[0])
                .unwrap(),
            BrowserPreviewControlServerMessage::BrowserPreviewRetired {
                request_id: "request".into(),
            }
        );
        assert!(peer.is_open());
    }
}

#[tokio::test(start_paused = true)]
async fn tickets_require_exact_live_principal_and_epoch() {
    let claims = VerifiedAuthClaims {
        identity: garcon_contract::auth::AuthTokenIdentity {
            owner_key: "owner".into(),
            credential_revision: 1,
            session_id: "session".into(),
        },
        username: "owner".into(),
        expires_at_ms: u64::MAX,
    };
    let (peer, _) =
        testing::peer_with_principal(1, BrowserPrincipal::Authenticated(claims.clone()));
    let ticket = issued_ticket(&peer, "request");
    let mut other = claims.clone();
    other.identity.session_id = "other".into();
    assert!(
        peer.consume_ticket(&ticket, &BrowserPrincipal::Authenticated(other))
            .is_none()
    );
    assert!(
        peer.consume_ticket(&ticket, &BrowserPrincipal::Local)
            .is_none()
    );
    let pending = peer.consume_ticket(&ticket, &peer.principal).unwrap();
    assert!(peer.consume_ticket(&ticket, &peer.principal).is_none());
    let expired = issued_ticket(&peer, "request");
    assert!(pending.epoch.is_cancelled());
    tokio::time::advance(PAIR_TIMEOUT).await;
    assert!(peer.consume_ticket(&expired, &peer.principal).is_none());
    let next = issued_ticket(&peer, "request");
    let replacement = peer.consume_ticket(&next, &peer.principal).unwrap();
    drop(pending);
    assert!(!replacement.epoch.is_cancelled());
    peer.send(bytes::Bytes::from_static(b"over budget"));
    assert!(replacement.epoch.is_cancelled());
    assert!(peer.issue_ticket("request").is_none());
}

#[tokio::test]
async fn shared_frame_preserves_the_wire_contract_for_distinct_watch_envelopes() {
    let frame = BrowserFrame {
        runtime_id: "runtime".into(),
        tab_id: "tab".into(),
        seq: 42,
        data_base64: "AA==".into(),
        width: 800,
        height: 600,
        viewport_width: 640.5,
        viewport_height: 480.,
    };
    let latest = Rc::new(RefCell::new(Some(PreviewFrame::decode(&frame).unwrap())));
    let executor = "executor\"\\";
    for watch in ["first\nwatch", "second\"watch"] {
        let pair = BrowserPreviewPair::default();
        let wire = testing::RecordingWire::default();
        pair.watch(
            (executor.into(), frame.tab_id.clone()),
            watch.into(),
            latest.clone(),
        );
        pair.drain(&wire).unwrap();
        let expected = BrowserPreviewHeader::BrowserFrame {
            watch_id: watch.into(),
            executor_id: executor.into(),
            runtime_id: frame.runtime_id.clone(),
            tab_id: frame.tab_id.clone(),
            seq: frame.seq,
            width: frame.width,
            height: frame.height,
            viewport_width: frame.viewport_width,
            viewport_height: frame.viewport_height,
        };
        assert_eq!(wire.deliveries.borrow()[0], expected.encode(&[0]).unwrap());
    }
}

#[tokio::test]
async fn maximum_binary_frame_fits_empty_browser_preview_and_never_charges_primary() {
    let id = "\u{1}".repeat(BROWSER_MAX_ID_BYTES);
    let frame = BrowserFrame {
        runtime_id: id.clone(),
        tab_id: id.clone(),
        seq: 9_007_199_254_740_991,
        data_base64: "A".repeat(BROWSER_MAX_FRAME_BASE64_BYTES),
        width: u32::MAX,
        height: u32::MAX,
        viewport_width: f64::MAX,
        viewport_height: f64::MAX,
    };
    let (peer, primary) = testing::peer(16);
    let (socket, _reader) = tokio::io::duplex(1);
    let browser_preview =
        BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
    peer.browser_preview.attach(browser_preview.clone());
    peer.browser_preview.watch(
        (id.clone(), id.clone()),
        id,
        Rc::new(RefCell::new(Some(PreviewFrame::decode(&frame).unwrap()))),
    );
    assert!(
        peer.browser_preview
            .drain(browser_preview.as_ref())
            .unwrap()
            .is_some()
    );
    assert!(
        (garcon_contract::browser::BROWSER_MAX_JPEG_BYTES..=WRITE_LIMIT)
            .contains(&browser_preview.buffered_amount())
    );
    peer.send(bytes::Bytes::from_static(b"chat"));
    assert_eq!(primary.deliveries.borrow().len(), 1);
    assert!(peer.is_open());
    peer.close(EXPIRED);
    assert_eq!(browser_preview.buffered_amount(), 0);
}

#[tokio::test(start_paused = true)]
async fn refusal_preserves_child_until_window_reopens() {
    let (peer, _) = testing::peer(4096);
    for _ in 0..7 {
        issued_ticket(&peer, "early");
    }
    tokio::time::advance(Duration::from_millis(250)).await;
    let ticket = issued_ticket(&peer, "live");
    let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
    peer.browser_preview
        .attach(Rc::new(testing::RecordingWire::default()));
    assert_eq!(
        peer.issue_ticket("retry"),
        Some(
            BrowserPreviewControlServerMessage::BrowserPreviewTicketRefused {
                request_id: "retry".into(),
                retry_after_ms: 750
            }
        )
    );
    assert!(!pairing.epoch.is_cancelled());
    assert!(peer.browser_preview.child.borrow().is_some());
    tokio::time::advance(Duration::from_millis(750)).await;
    issued_ticket(&peer, "replacement");
    assert!(pairing.epoch.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn another_tabs_ack_cannot_extend_the_stalled_deadline() {
    use tokio::io::AsyncWriteExt;
    let (peer, primary) = testing::peer(4096);
    let ticket = issued_ticket(&peer, "shared");
    let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
    let (socket, mut proxy) = tokio::io::duplex(4096);
    let wire = BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
    peer.browser_preview.attach(wire.clone());
    for tab in ["a", "b"] {
        let frame = BrowserFrame {
            runtime_id: "r".into(),
            tab_id: tab.into(),
            seq: 1,
            data_base64: "AA==".into(),
            width: 1,
            height: 1,
            viewport_width: 1.,
            viewport_height: 1.,
        };
        peer.browser_preview.watch(
            ("local".into(), tab.into()),
            tab.into(),
            Rc::new(RefCell::new(PreviewFrame::decode(&frame))),
        );
    }
    let started = Instant::now();
    let ack = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let data=br#"{"type":"browser-frame-ack","executorId":"local","runtimeId":"r","tabId":"b","watchId":"b","seq":1}"#;
        let mut bytes = vec![0x81, 128 | u8::try_from(data.len()).unwrap(), 0, 0, 0, 0];
        bytes.extend(data);
        proxy.write_all(&bytes).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let watches = peer.browser_preview.watches.borrow();
        assert!(watches[0].deadline.is_some());
        assert_eq!(watches[1].sent, Some(1));
        assert!(watches[1].deadline.is_none());
    };
    tokio::join!(pairing.drive(wire.as_ref(), None, Duration::ZERO), ack);
    assert_eq!(started.elapsed(), ACK_TIMEOUT);
    assert_eq!(wire.local_close(), Some(STALLED));
    drop(pairing);
    assert_eq!(primary.deliveries.borrow().len(), 1);
    assert!(peer.is_open());
}

#[tokio::test(start_paused = true)]
async fn malformed_and_wrong_lane_messages_only_retire_preview() {
    use tokio::io::AsyncWriteExt;
    let (peer, primary) = testing::peer(4096);
    for (opcode, data) in [
        (0x81, b"invalid".as_slice()),
        (0x81, br#"{"type":"browser-watch"}"#.as_slice()),
        (0x82, br#"{"type":"browser-frame-ack","executorId":"local","runtimeId":"r","tabId":"t","watchId":"w","seq":1}"#.as_slice()),
    ] {
        let ticket = issued_ticket(&peer, "child");
        let pairing = peer.consume_ticket(&ticket, &peer.principal).unwrap();
        let (socket, mut client) = tokio::io::duplex(4096);
        let wire = BrowserTransport::browser_preview(socket, ACK_LIMIT, WRITE_LIMIT).unwrap();
        peer.browser_preview.attach(wire.clone());
        let mut bytes = vec![opcode, 128 | u8::try_from(data.len()).unwrap(), 0, 0, 0, 0];
        bytes.extend(data);
        client.write_all(&bytes).await.unwrap();
        pairing.drive(wire.as_ref(), None, Duration::ZERO).await;
        assert_eq!(wire.local_close(), Some(INVALID));
        drop(pairing);
        assert_eq!(primary.deliveries.take().len(), 1);
        assert!(peer.is_open());
    }
}
