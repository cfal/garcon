use std::net::{Ipv4Addr, SocketAddr};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

use super::*;

pub(super) struct Browser(TcpStream);

impl Browser {
    pub(super) async fn connect(controller: &Controller) -> Self {
        Self::connect_at(
            (Ipv4Addr::LOCALHOST, controller.address.port()).into(),
            None,
        )
        .await
    }

    pub(super) async fn connect_at(address: SocketAddr, token: Option<&str>) -> Self {
        let socket = TcpStream::connect(address).await.unwrap();
        let mut browser = Self(socket);
        let auth = token.map_or_else(String::new, |token| {
            format!("Authorization: Bearer {token}\r\n")
        });
        browser
            .0
            .write_all(
                format!(
                    concat!(
                        "GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\n",
                        "Upgrade: websocket\r\nConnection: Upgrade\r\n",
                        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
                        "Sec-WebSocket-Version: 13\r\n{}\r\n",
                    ),
                    auth
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(browser.0.read_u8().await.unwrap());
        }
        assert!(headers.starts_with(b"HTTP/1.1 101 "));
        browser
    }

    pub(super) async fn send(&mut self, value: Value) {
        Self::send_to(&mut self.0, value).await;
    }

    pub(super) async fn send_to(stream: &mut (impl AsyncWrite + Unpin), value: Value) {
        let payload = serde_json::to_vec(&value).unwrap();
        let len = u16::try_from(payload.len()).unwrap();
        let mask = [1, 2, 3, 4];
        let mut frame = if len < 126 {
            vec![0x81, 0x80 | len as u8]
        } else {
            let mut header = vec![0x81, 0x80 | 126];
            header.extend(len.to_be_bytes());
            header
        };
        frame.extend(mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        stream.write_all(&frame).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        Self::receive_from(&mut self.0).await
    }

    pub(super) async fn receive_from(stream: &mut (impl AsyncRead + Unpin)) -> Value {
        assert_eq!(stream.read_u8().await.unwrap(), 0x81);
        let length = match stream.read_u8().await.unwrap() {
            126 => usize::from(stream.read_u16().await.unwrap()),
            127 => usize::try_from(stream.read_u64().await.unwrap()).unwrap(),
            n => usize::from(n),
        };
        let mut payload = vec![0; length];
        stream.read_exact(&mut payload).await.unwrap();
        garcon_js::json::from_slice_in_transcript_envelope(&payload).unwrap()
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn into_stream(self) -> TcpStream {
        self.0
    }

    pub(super) async fn next_matching(&mut self, types: &[&str]) -> Value {
        loop {
            let event = self.receive().await;
            if types.contains(&event["type"].as_str().unwrap()) {
                return event;
            }
        }
    }

    async fn ping(&mut self, request_id: &str) {
        self.send(json!({"type":"ws-ping","clientRequestId":request_id,"sentAt":0}))
            .await;
        let pong = self
            .next_matching(&["ws-pong", "chat-list-refresh-requested"])
            .await;
        assert_eq!(pong["type"], "ws-pong", "{pong}");
        assert_eq!(pong["clientRequestId"], request_id);
    }
}

#[tokio::test]
async fn mounted_replay_reports_a_missing_page_instead_of_subscribing_without_progress() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            f.publish("Synthetic first row");
            f.publish("Synthetic second row");
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                let request = |id: &str| json!({
                    "type": "chat-subscribe", "clientRequestId": id,
                    "chatId": CHAT, "transcriptViewId": f.view.as_str(), "afterOrdinal": 1,
                });
                let replies = ["chat-subscribed", "client-request-error"];
                browser.send(request("complete")).await;
                let page = browser.next_matching(&replies).await;
                assert_eq!(page["type"], "chat-subscribed", "{page}");
                assert_eq!(page["nextAfterOrdinal"], 2);

                let db = rusqlite::Connection::open(&f.db).unwrap();
                assert_eq!(db.execute(
                    "DELETE FROM transcript_rows WHERE view_id = ? AND ordinal = 2",
                    [f.view.as_str()],
                ).unwrap(), 1);
                drop(db);
                assert_eq!(f.watermark(CHAT).unwrap().ordinal, 2);

                browser.send(request("missing")).await;
                assert_eq!(browser.next_matching(&replies).await, json!({
                    "type": "client-request-error", "clientRequestId": "missing",
                    "requestType": "chat-subscribe", "chatId": CHAT, "code": "HISTORY_LOAD_FAILED",
                    "message": "Transcript replay page did not advance its cursor", "retryable": true,
                }));
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn broadcasts_cli_rows_and_provider_errors_without_updating_the_preview() {
    use garcon_contract::cli_presentation::{
        CliBodyDisclosure, CliCustomStyle, CliPresentation, CliRowFormat,
    };
    use garcon_ledger::service::AppendChatRowInput;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"attach","sentAt":0}))
                    .await;
                assert_eq!(
                    browser.next_matching(&["ws-pong"]).await["clientRequestId"],
                    "attach"
                );
                f.publish("Synthetic preview answer");
                let first = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(
                    first["messages"][0]["message"]["content"],
                    "Synthetic preview answer"
                );
                let chat = ChatId::parse_str(CHAT).unwrap();
                let metadata = &f.controller.chats().execution.start_commands.metadata;
                let baseline = metadata.get_chat_metadata(&chat).unwrap();
                assert_eq!(baseline.last_message, "Synthetic preview answer");

                for (index, (style, presentation)) in [
                    ("info", CliPresentation::Info),
                    ("notice", CliPresentation::Notice),
                    ("error", CliPresentation::Error),
                    (
                        "custom",
                        CliPresentation::Custom {
                            custom_style: CliCustomStyle {
                                light_accent: "#123456".into(),
                                dark_accent: "#abcdef".into(),
                            },
                        },
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    f.with_writer(CHAT, || {
                        f.ledger.append_chat_row(
                            CHAT,
                            AppendChatRowInput {
                                view_id: &f.view,
                                client_message_id: style,
                                presentation: &presentation,
                                format: CliRowFormat::Plain,
                                disclosure: CliBodyDisclosure::Expanded,
                                title: Some("Synthetic CLI heading"),
                                content: "Synthetic CLI body",
                            },
                        )
                    })
                    .unwrap();
                    let frame = browser.next_matching(&["chat-messages"]).await;
                    assert_eq!(frame["transcriptViewId"], f.view.as_str());
                    assert_eq!(frame["messages"].as_array().unwrap().len(), 1);
                    assert_eq!(frame["messages"][0]["ordinal"], index + 2);
                    assert_eq!(frame["messages"][0]["message"]["type"], "cli-row");
                    assert_eq!(
                        frame["messages"][0]["message"]["presentation"],
                        serde_json::to_value(&presentation).unwrap()
                    );
                    assert_eq!(metadata.get_chat_metadata(&chat), Some(baseline.clone()));
                }

                let producer = f.producer().unwrap();
                producer
                    .sink()
                    .publish(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow {
                            message: message("error", RESULT_AT, "Synthetic provider error"),
                            provider_meta: None,
                        }],
                    })
                    .unwrap();
                producer.close().unwrap();
                let frame = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(frame["messages"][0]["ordinal"], 6);
                assert_eq!(frame["messages"][0]["message"]["type"], "error");
                assert_eq!(metadata.get_chat_metadata(&chat), Some(baseline));
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn drains_registered_cli_row_on_both_sockets_before_closing_the_ledger() {
    use futures::poll;
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::open(false).await;
            timeout(WAIT, async {
                let wiring = f.controller.chats().wiring_for_test().clone();
                let mut a = Browser::connect(&f.controller).await;
                let mut b = Browser::connect(&f.controller).await;
                for browser in [&mut a, &mut b] {
                    browser.send(json!({
                        "type": "chat-subscribe", "chatId": CHAT, "clientRequestId": "subscribe",
                        "transcriptViewId": f.view.as_str(), "afterOrdinal": 0,
                    })).await;
                    let subscribed = browser.next_matching(&["chat-subscribed", "client-request-error"]).await;
                    assert_eq!(subscribed["type"], "chat-subscribed", "{subscribed}");
                    assert_eq!(subscribed["throughOrdinal"], 0);
                }
                let (entered, holding) = oneshot::channel();
                let (release, held) = oneshot::channel();
                wiring.schedule_chat_task_for_test(CHAT, async move {
                    entered.send(()).unwrap();
                    held.await.unwrap();
                    Ok(())
                });
                holding.await.unwrap();
                let observed = Rc::new(Cell::new(0));
                let _observer = f.ledger.subscribe(Rc::new({
                    let observed = observed.clone();
                    move |event| {
                        if matches!(event.as_ref(), TranscriptCommitEvent::Rows { chat_id, .. } if chat_id == CHAT) {
                            observed.set(observed.get() + 1);
                            return TranscriptCommitWork::Complete(Err("synthetic observer error".into()));
                        }
                        TranscriptCommitWork::Complete(Ok(()))
                    }
                }));
                let (status, _, receipt) = f.http("POST", "rows", json!({
                    "chatId": CHAT, "transcriptViewId": f.view.as_str(),
                    "clientRequestId": "before-seal", "clientMessageId": "committed-before-seal",
                    "presentation": {"style": "notice"}, "format": "plain", "disclosure": "expanded",
                    "content": "Synthetic committed row",
                })).await;
                assert_eq!(status, 200, "{receipt}");
                assert_eq!(receipt["ordinal"], 1);
                let db = rusqlite::Connection::open_with_flags(
                    &f.db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                ).unwrap();
                let row: (String, i64, String, String) = db.query_row(
                    "SELECT view_id, ordinal, client_message_id, payload_json FROM transcript_rows",
                    [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                ).unwrap();
                assert_eq!(row.0, f.view.as_str());
                assert_eq!(row.1, 1);
                assert_eq!(row.2, "committed-before-seal");
                assert!(row.3.contains("Synthetic committed row"));
                drop(db);
                f.ledger.capture_after_commit_dispatch(CHAT, || ()).await;
                let mut fanout = wiring.capture_commit_fanout(CHAT);
                assert!(poll!(&mut fanout).is_pending());
                wiring.notify_chat_preambles_invalidated(&ChatId::parse_str(CHAT).unwrap(), 741);
                let (checked, published_while_open) = oneshot::channel();
                wiring.schedule_chat_task_for_test(CHAT, {
                    let store = f.store.clone();
                    async move {
                        assert_eq!(fixture_watermark(&store, CHAT).unwrap().ordinal, 1);
                        checked.send(()).unwrap();
                        Ok(())
                    }
                });
                let surface = f.controller.resources.chats.take().unwrap();
                let quiesced = surface.quiesce_execution();
                let mut dispose = Box::pin(surface.dispose(quiesced));
                assert!(poll!(&mut dispose).is_pending());
                assert!(poll!(&mut fanout).is_pending());
                release.send(()).unwrap();
                let (result, ()) = tokio::join!(dispose, async {
                    for browser in [&mut a, &mut b] {
                        let types = ["chat-messages", "chat-preambles-invalidated"];
                        let frame = browser.next_matching(&types).await;
                        assert_eq!(frame["type"], "chat-messages", "{frame}");
                        assert_eq!(frame["chatId"], CHAT);
                        assert_eq!(frame["transcriptViewId"], f.view.as_str());
                        assert_eq!(frame["firstOrdinal"], 1);
                        assert_eq!(frame["lastOrdinal"], 1);
                        assert_eq!(frame["messages"][0]["message"]["content"], "Synthetic committed row");
                        let sentinel = browser.next_matching(&types).await;
                        assert_eq!(sentinel["type"], "chat-preambles-invalidated", "{sentinel}");
                        assert_eq!(sentinel["chatId"], CHAT);
                        assert_eq!(sentinel["revision"], 741);
                    }
                    fanout.await;
                    published_while_open.await.unwrap();
                });
                result.unwrap();
                assert_eq!(observed.get(), 1);
            }).await.unwrap();
            f.controller.shutdown().await.unwrap();
            if f.store.uses_managed_residency() {
                let error = f.store.capture_chat_key(CHAT).unwrap_err();
                assert_eq!(
                    error.downcast_ref(),
                    Some(&garcon_ledger::store::LedgerAdmissionError::Sealed)
                );
            } else {
                assert!(f.store.high_watermark(CHAT).is_err());
            }
        })
        .await;
}

#[tokio::test]
async fn reload_replies_between_view_replacement_and_activity_on_the_requesting_socket() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            // Cross the ledger read page boundary so replacement fanout yields.
            *fixture.provider.history.borrow_mut() = (0..1_001)
                .map(|i| imported("assistant-message", AT, &format!("Synthetic row {i}")))
                .collect();
            timeout(WAIT, async {
                let mut browser = Browser::connect(&fixture.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"attach","sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;
                fixture.publish("Before replacement");
                browser
                    .send(json!({"type":"chat-reload","chatId":CHAT,"clientRequestId":"reload"}))
                    .await;

                let types = [
                    "chat-messages",
                    "chat-transcript-replaced",
                    "chat-reloaded",
                    "chat-activity-updated",
                    "client-request-error",
                ];
                let rows = browser.next_matching(&types).await;
                assert_eq!(rows["type"], "chat-messages", "{rows}");
                assert_eq!(rows["transcriptViewId"], fixture.view.as_str());
                let replacement = browser.next_matching(&types).await;
                assert_eq!(
                    replacement["type"], "chat-transcript-replaced",
                    "{replacement}"
                );
                let reply = browser.next_matching(&types).await;
                assert_eq!(reply["type"], "chat-reloaded", "{reply}");
                assert_eq!(reply["clientRequestId"], "reload");
                assert_eq!(replacement["chatId"], CHAT);
                assert_eq!(
                    replacement["previousTranscriptViewId"],
                    fixture.view.as_str()
                );
                assert_eq!(replacement["transcriptViewId"], reply["transcriptViewId"]);
                assert_ne!(reply["transcriptViewId"], fixture.view.as_str());
                let activity = browser.next_matching(&types).await;
                assert_eq!(activity["type"], "chat-activity-updated", "{activity}");
                assert_eq!(activity["chatId"], CHAT);
                assert_eq!(activity.get("activityStatus"), Some(&Value::Null));
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn invalidates_the_browser_list_once_after_paced_startup_metadata_repair_completes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            fixture.publish("Repaired preview");
            let Fixture { controller, provider, _root: root, .. } = fixture;
            controller.shutdown().await.unwrap();

            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            config.project_base_path = base.clone();
            let (release, hold) = oneshot::channel();
            let controller =
                start_with_repair_gate(config, Rc::new(Local::new(base, &provider)), Some(hold))
                    .await;
            timeout(WAIT, async {
                let mut browser = Browser::connect(&controller).await;
                browser.ping("before-repair").await;
                assert_ne!(last_preview(&controller).await, "Repaired preview");
                release.send(()).unwrap();
                let event = browser.next_matching(&["chat-list-refresh-requested"]).await;
                assert_eq!(event, json!({"type":"chat-list-refresh-requested","reason":"metadata-repaired","chatId":null}));
                assert_eq!(last_preview(&controller).await, "Repaired preview");
                browser.ping("after-repair").await;
            })
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn last_preview(controller: &Controller) -> Value {
    let (status, body) = super::super::get_fixture_route(controller, "/api/v1/chats").await;
    assert!(status.starts_with("HTTP/1.1 200 "), "{status}: {body}");
    let data = garcon_js::json::parse(&body).unwrap();
    assert_eq!(data["sessions"][0]["id"], CHAT);
    data["sessions"][0]["preview"]["lastMessage"].clone()
}
