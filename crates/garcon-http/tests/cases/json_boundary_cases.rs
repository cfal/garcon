use std::{cell::RefCell, convert::Infallible, error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{
    errors::DiagnosticError,
    http_body::{JsonBodyError, parse_json_body},
};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    chat_message_coercion::ChatImage,
    chat_types::UserMessage,
};
use garcon_http::route_error::malformed_json_response;
use garcon_interface::diagnostics::error_metadata;
use garcon_js::{Number, json};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_ledger_row},
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    errors::{LedgerCodecError, LedgerError},
    input_submission::input_detail,
    staging_views::{encode_drafts, materialize_rows},
};
use garcon_link::{
    message_session::{SessionError, SessionSocket},
    rpc::ExecutorRpc,
    session_transport::SessionTransport,
};
use http::Request;
use http_body_util::StreamBody;
use hyper::body::Frame;
use serde::Deserialize;
use serde_json::{Value, json};

const AT: &str = "2026-11-28T09:00:00.000Z";
const VIEW: &str = "fixture-view";

#[derive(Deserialize)]
#[serde(untagged)]
enum Part {
    Text(String),
    Repeat { repeat: String, times: usize },
    Hex { hex: String },
}

#[derive(Deserialize)]
struct Body {
    parts: Vec<Part>,
    #[serde(default)]
    cuts: Vec<usize>,
}

impl Body {
    fn bytes(&self) -> Bytes {
        let mut bytes = Vec::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => bytes.extend_from_slice(text.as_bytes()),
                Part::Repeat { repeat, times } => {
                    for _ in 0..*times {
                        bytes.extend_from_slice(repeat.as_bytes());
                    }
                }
                Part::Hex { hex } => {
                    assert!(hex.len().is_multiple_of(2));
                    for index in (0..hex.len()).step_by(2) {
                        bytes.push(u8::from_str_radix(&hex[index..index + 2], 16).unwrap());
                    }
                }
            }
        }
        Bytes::from(bytes)
    }

    async fn json(&self) -> Result<Value, JsonBodyError<Infallible>> {
        let bytes = self.bytes();
        let mut cuts: Vec<usize> = self
            .cuts
            .iter()
            .copied()
            .filter(|cut| *cut > 0 && *cut < bytes.len())
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        cuts.push(bytes.len());
        let mut start = 0;
        let frames = cuts.into_iter().map(|end| {
            let frame = Frame::data(bytes.slice(start..end));
            start = end;
            Ok::<_, Infallible>(frame)
        });
        parse_json_body(
            Request::post("/fixture")
                .header("content-type", "application/json")
                .body(StreamBody::new(futures::stream::iter(frames)))
                .unwrap(),
        )
        .await
    }
}

async fn http(body: Body) -> Value {
    match body.json().await {
        Ok(value) => {
            let wire = json::stringify(&value);
            json::drop_value(value);
            json!({ "status": 200, "body": wire })
        }
        Err(JsonBodyError::Malformed(error)) => {
            let response = malformed_json_response(error);
            let body = std::str::from_utf8(response.body().as_deref().unwrap()).unwrap();
            json!({ "status": response.status().as_u16(), "body": body })
        }
        Err(JsonBodyError::Read(never)) => match never {},
    }
}

struct FixtureSocket;

impl SessionSocket for FixtureSocket {
    fn send(&self, _: String) -> Result<(), SessionError> {
        Ok(())
    }

    fn close(&self) {}
}

fn rpc(body: Body) -> Value {
    let received = Rc::new(RefCell::new(None));
    let transport = SessionTransport::new(
        "fixture-session".into(),
        "fixture-peer".into(),
        Rc::new({
            let received = received.clone();
            move |error| {
                received.replace(Some(json!({ "error": error.to_string() })));
            }
        }),
        Default::default(),
    )
    .unwrap();
    let socket = transport.attach(Rc::new(FixtureSocket)).unwrap();
    let rpc = ExecutorRpc::new(transport.clone(), Default::default());
    rpc.set_producer_handler(Rc::new({
        let received = received.clone();
        move |frame| {
            let notification: json::Opaque =
                json::from_str_in_transcript_envelope(frame.notification.unwrap_or("null"))
                    .unwrap();
            let frame = garcon_link::rpc_protocol::AgentProducerFrame {
                seq: frame.seq,
                notification,
            };
            received.replace(Some(json!({ "wire": json::to_string(&frame).unwrap() })));
            Ok(())
        }
    }));
    socket.receive(String::from_utf8(body.bytes().to_vec()).unwrap());
    let outcome = received.take().expect("the frame settles synchronously");
    transport.close(None);
    outcome
}

fn ledger_error(error: &(dyn Error + 'static)) -> Value {
    let name = if let Some(error) = error.downcast_ref::<LedgerCodecError>() {
        error.diagnostic_metadata().name
    } else if let Some(error) = error.downcast_ref::<LedgerError>() {
        error.diagnostic_metadata().name
    } else {
        error_metadata(error).name
    };
    json!({ "name": name, "error": error.to_string() })
}

fn stored_ledger(body: Body) -> Value {
    let row = match decode_ledger_row(&StoredLedgerRow {
        view_id: VIEW.into(),
        ordinal: Number(1.0),
        at: AT.into(),
        kind: "notice".into(),
        client_message_id: None,
        payload_json: String::from_utf8(body.bytes().to_vec()).unwrap(),
    }) {
        Ok(row) => row,
        Err(error) => return ledger_error(&error),
    };
    let LedgerRowData::Notice {
        detail: LedgerNoticeDetail::Other(detail),
        ..
    } = row.data
    else {
        unreachable!("the fixture is an ordinary notice");
    };
    json!({ "wire": json::stringify(&detail) })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentFixture {
    content: String,
    data: String,
    name: String,
    mime_type: Option<String>,
    at: Option<String>,
    id: Option<String>,
}

async fn staged_attachment(body: Body) -> Result<Value, CaseError> {
    let parsed = body
        .json()
        .await
        .map_err(|error| CaseError::new("MalformedJsonError", error.to_string()))?;
    let fixture: AttachmentFixture = serde_json::from_value(parsed)
        .map_err(|error| CaseError::undeliverable(error.to_string()))?;
    let mime_type = fixture.mime_type.unwrap_or_else(|| "image/png".into());
    let detail = input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: fixture.content,
            images: Some(vec![ChatImage {
                data: fixture.data.clone(),
                name: fixture.name.clone(),
                mime_type: Some(mime_type.clone()),
            }]),
            metadata: None,
            presentation: None,
        },
        vec![AgentAttachment {
            kind: AgentAttachmentKind::Image,
            data: fixture.data,
            name: Some(fixture.name),
            mime_type,
        }],
        Some(fixture.id.unwrap_or_else(|| "client".into())),
        false,
    );
    let drafts = [LedgerRowDraft {
        at: fixture.at.unwrap_or_else(|| AT.into()),
        provider_meta: None,
        data: LedgerRowData::UserInput { detail },
    }];
    let encoded = match encode_drafts(&drafts) {
        Ok(encoded) => encoded,
        Err(error) => return Ok(ledger_error(error.as_ref())),
    };
    let view = transcript_view_id(VIEW).unwrap();
    let rows = match materialize_rows(&view, &encoded, 1) {
        Ok(rows) => rows,
        Err(error) => return Ok(ledger_error(error.as_ref())),
    };
    let value =
        json::to_value(&rows[0]).map_err(|error| CaseError::undeliverable(error.to_string()))?;
    Ok(json!({
        "payload": encoded[0].encoded.payload_json,
        "materialized": json::stable_stringify(&value),
    }))
}

#[test]
fn seeded_json_boundaries_replay_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/json-boundary"),
        |function, args| {
            let body: Body = serde_json::from_value(unknown(function, args.get(1))?.into_owned())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            match function {
                "httpJsonBoundary" => Ok(runtime.block_on(http(body))),
                "rpcJsonBoundary" => Ok(rpc(body)),
                "storedLedgerBoundary" => Ok(stored_ledger(body)),
                "stagedAttachmentBoundary" => runtime.block_on(staged_attachment(body)),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}
