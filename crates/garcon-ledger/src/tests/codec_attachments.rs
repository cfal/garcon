use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    chat_message_coercion::ChatImage,
    chat_types::UserMessage,
};
use garcon_js::{Number, json};
use serde_json::{Value, json};

use crate::{
    codec::{
        StoredLedgerRow, decode_ledger_row, encode_draft_for_staging, encode_ledger_draft,
        materialize_staged_row,
    },
    contracts::{
        LedgerRow, LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, transcript_view_id,
    },
};

const AT: &str = "2026-01-01T00:00:00.000Z";
const VIEW: &str = "synthetic-view";
const CLIENT: &str = "synthetic-client";

fn chat_image(data: &str, name: &str, mime_type: Option<&str>) -> ChatImage {
    ChatImage {
        data: data.into(),
        name: name.into(),
        mime_type: mime_type.map(str::to_owned),
    }
}

fn attachment(data: &str, name: Option<&str>, mime_type: &str) -> AgentAttachment {
    AgentAttachment {
        kind: AgentAttachmentKind::Image,
        data: data.into(),
        name: name.map(str::to_owned),
        mime_type: mime_type.into(),
    }
}

fn image_attachments(images: &[ChatImage]) -> Vec<AgentAttachment> {
    images
        .iter()
        .map(|image| AgentAttachment {
            kind: AgentAttachmentKind::Image,
            data: image.data.clone(),
            name: (!image.name.is_empty()).then(|| image.name.clone()),
            mime_type: image
                .mime_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".into()),
        })
        .collect()
}

fn user_input_draft(
    images: Option<Vec<ChatImage>>,
    attachments: Vec<AgentAttachment>,
) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: LedgerUserInputDetail {
                client_message_id: Some(CLIENT.into()),
                message: UserMessage {
                    timestamp: AT.into(),
                    content: "Synthetic input".into(),
                    images,
                    metadata: None,
                    presentation: None,
                },
                attachments,
                steer: false,
                preamble_boundary: None,
                preamble_prefix_receipt: None,
            },
        },
    }
}

fn inline_payload(draft: &LedgerRowDraft) -> String {
    let LedgerRowData::UserInput { detail } = &draft.data else {
        panic!("expected a user-input draft");
    };
    json::stable_stringify(&json!({
        "providerMeta": null,
        "value": serde_json::to_value(detail).unwrap(),
    }))
}

fn decode(payload_json: &str) -> Result<LedgerRow, String> {
    decode_ledger_row(&StoredLedgerRow {
        view_id: VIEW.into(),
        ordinal: Number(1.0),
        kind: "user-input".into(),
        at: AT.into(),
        client_message_id: Some(CLIENT.into()),
        payload_json: payload_json.into(),
    })
    .map_err(|error| error.to_string())
}

fn single_copy(payload: &Value) -> bool {
    payload["value"].get("attachments").is_none()
}

fn encodes_as_inline(draft: &LedgerRowDraft, stored_once: bool) -> Result<LedgerRow, String> {
    let encoded = encode_ledger_draft(draft).unwrap();
    let payload = json::parse(&encoded.payload_json).unwrap();
    assert_eq!(
        single_copy(&payload),
        stored_once,
        "{}",
        encoded.payload_json
    );
    let mut expected = json::parse(&inline_payload(draft)).unwrap();
    if stored_once {
        expected["value"]
            .as_object_mut()
            .unwrap()
            .shift_remove("attachments");
    }
    assert_eq!(payload, expected);
    let decoded = decode(&encoded.payload_json);
    assert_eq!(decoded, decode(&inline_payload(draft)));

    let (staged, user_input) = encode_draft_for_staging(draft).unwrap();
    assert_eq!(staged, encoded);
    if let Some(value) = &user_input {
        assert_eq!(value.get("attachments").is_none(), stored_once);
    }
    let view_id = transcript_view_id(VIEW).unwrap();
    let materialized = materialize_staged_row(&view_id, 1, draft, &staged, user_input.as_ref())
        .map_err(|error| error.to_string());
    assert_eq!(materialized, decoded);
    decoded
}

fn decoded_attachments(row: LedgerRow) -> Vec<AgentAttachment> {
    let LedgerRowData::UserInput { detail } = row.data else {
        panic!("expected a user-input row");
    };
    detail.attachments
}

#[test]
fn image_attachments_store_each_data_url_once() {
    let images = vec![
        chat_image(
            "data:image/png;base64,Zmlyc3Q=",
            "first.png",
            Some("image/png"),
        ),
        chat_image(
            "data:image/webp;base64,c2Vjb25k",
            "second.webp",
            Some("image/webp"),
        ),
    ];
    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    let encoded = encode_ledger_draft(&draft).unwrap();
    let inline = inline_payload(&draft);
    for image in &images {
        assert_eq!(encoded.payload_json.matches(image.data.as_str()).count(), 1);
        assert_eq!(inline.matches(image.data.as_str()).count(), 2);
    }
    let row = encodes_as_inline(&draft, true).unwrap();
    assert_eq!(row.data, draft.data);
}

#[test]
fn file_and_video_attachments_restating_their_images_are_stored_once() {
    let images = vec![
        chat_image(
            "data:video/mp4;base64,dmlkZW8=",
            "clip.mp4",
            Some("video/mp4"),
        ),
        chat_image(
            "data:application/pdf;base64,cGRm",
            "notes.pdf",
            Some("application/pdf"),
        ),
        chat_image(
            "data:text/plain;base64,dGV4dA==",
            "notes.txt",
            Some("text/plain"),
        ),
    ];
    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    let row = encodes_as_inline(&draft, true).unwrap();
    assert_eq!(row.data, draft.data);
}

#[test]
fn an_image_without_a_name_or_mime_type_restates_as_an_untyped_attachment() {
    let images = vec![chat_image("data:;base64,YQ==", "", None)];
    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    let row = encodes_as_inline(&draft, true).unwrap();
    assert_eq!(
        decoded_attachments(row),
        [attachment(
            "data:;base64,YQ==",
            None,
            "application/octet-stream"
        )]
    );

    let typed = user_input_draft(
        Some(images),
        vec![attachment("data:;base64,YQ==", None, "image/png")],
    );
    let row = encodes_as_inline(&typed, false).unwrap();
    assert_eq!(row.data, typed.data);

    let blank = vec![chat_image("data:;base64,Yg==", "b.bin", Some(""))];
    let draft = user_input_draft(Some(blank.clone()), image_attachments(&blank));
    assert!(encodes_as_inline(&draft, false).is_err());

    let untyped = attachment(
        "data:;base64,Yg==",
        Some("b.bin"),
        "application/octet-stream",
    );
    let draft = user_input_draft(Some(blank), vec![untyped.clone()]);
    let row = encodes_as_inline(&draft, true).unwrap();
    assert_eq!(decoded_attachments(row), [untyped]);
}

#[test]
fn duplicate_images_restate_one_attachment_each() {
    let image = chat_image("data:image/gif;base64,Z2lm", "same.gif", Some("image/gif"));
    let images = vec![image.clone(), image];
    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    let encoded = encode_ledger_draft(&draft).unwrap();
    assert_eq!(
        encoded
            .payload_json
            .matches(images[0].data.as_str())
            .count(),
        2
    );
    let row = encodes_as_inline(&draft, true).unwrap();
    assert_eq!(row.data, draft.data);

    let single = user_input_draft(Some(images.clone()), image_attachments(&images[..1]));
    let row = encodes_as_inline(&single, false).unwrap();
    assert_eq!(row.data, single.data);
}

#[test]
fn attachments_that_do_not_restate_the_images_stay_inline() {
    let images = vec![
        chat_image("data:image/png;base64,YQ==", "a.png", Some("image/png")),
        chat_image(
            "data:application/pdf;base64,Yg==",
            "b.pdf",
            Some("application/pdf"),
        ),
    ];
    let restated = image_attachments(&images);
    let mut reordered = restated.clone();
    reordered.reverse();
    let mut renamed = restated.clone();
    renamed[0].name = Some("other.png".into());
    let mut unnamed = restated.clone();
    unnamed[0].name = None;
    let mut retyped = restated.clone();
    retyped[1].mime_type = "application/octet-stream".into();
    let mut extended = restated.clone();
    extended.push(attachment(
        "data:image/gif;base64,Yw==",
        Some("c.gif"),
        "image/gif",
    ));
    let mut redrawn = restated.clone();
    redrawn[1].data = "data:application/pdf;base64,Yw==".into();
    let draft = user_input_draft(Some(images.clone()), redrawn.clone());
    let row = encodes_as_inline(&draft, false).unwrap();
    assert_eq!(decoded_attachments(row), redrawn);
    for (images, attachments) in [
        (Some(images.clone()), restated[..1].to_vec()),
        (Some(images.clone()), reordered),
        (Some(images.clone()), renamed),
        (Some(images.clone()), unnamed),
        (Some(images.clone()), retyped),
        (Some(images.clone()), extended),
        (Some(Vec::new()), restated.clone()),
        (None, restated.clone()),
    ] {
        let draft = user_input_draft(images, attachments);
        let row = encodes_as_inline(&draft, false).unwrap();
        assert_eq!(row.data, draft.data);
    }

    let mut emptied = restated;
    emptied[1].data.clear();
    let draft = user_input_draft(Some(images.clone()), emptied);
    assert!(encodes_as_inline(&draft, false).is_err());

    let blank = vec![chat_image("", "a.png", Some("image/png"))];
    let draft = user_input_draft(Some(blank.clone()), image_attachments(&blank));
    assert_eq!(
        encodes_as_inline(&draft, false).unwrap_err(),
        "attachment data must be a non-empty string"
    );

    for images in [None, Some(Vec::new()), Some(images)] {
        let draft = user_input_draft(images, Vec::new());
        let row = encodes_as_inline(&draft, false).unwrap();
        assert_eq!(row.data, draft.data);
    }
}

#[test]
fn stored_rows_with_inline_attachments_decode_as_stored() {
    let images = vec![chat_image(
        "data:image/png;base64,YQ==",
        "a.png",
        Some("image/png"),
    )];
    for attachments in [
        image_attachments(&images),
        vec![attachment("data:image/png;base64,YQ==", None, "image/png")],
    ] {
        let draft = user_input_draft(Some(images.clone()), attachments.clone());
        let row = decode(&inline_payload(&draft)).unwrap();
        assert_eq!(row.data, draft.data);
        assert_eq!(decoded_attachments(row), attachments);
    }

    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    for stored in [
        Value::Null,
        json!({}),
        json!([{"kind": "video", "data": "data:video/mp4;base64,dg==", "name": null, "mimeType": "video/mp4"}]),
        json!([{"kind": "image", "data": "", "name": null, "mimeType": "image/png"}]),
    ] {
        let mut payload = json::parse(&inline_payload(&draft)).unwrap();
        payload["value"]["attachments"] = stored;
        assert!(decode(&json::stable_stringify(&payload)).is_err());
    }
}

#[test]
fn compact_rows_the_encoder_cannot_produce_do_not_decode() {
    let images = vec![
        chat_image("data:image/png;base64,YQ==", "a.png", Some("image/png")),
        chat_image("data:image/png;base64,Yg==", "b.png", None),
    ];
    let draft = user_input_draft(Some(images.clone()), image_attachments(&images));
    let compact = json::parse(&encode_ledger_draft(&draft).unwrap().payload_json).unwrap();
    assert!(single_copy(&compact));
    assert_eq!(
        decode(&json::stable_stringify(&compact)).map(decoded_attachments),
        Ok(image_attachments(&images))
    );

    let with_images = |images: Option<Value>| {
        let mut payload = compact.clone();
        let message = payload["value"]["message"].as_object_mut().unwrap();
        match images {
            Some(images) => message.insert("images".into(), images),
            None => message.shift_remove("images"),
        };
        payload
    };
    let with_second_image = |image: Value| {
        let mut payload = compact.clone();
        payload["value"]["message"]["images"][1] = image;
        payload
    };
    for payload in [
        with_images(None),
        with_images(Some(Value::Null)),
        with_images(Some(json!([]))),
        with_images(Some(json!({}))),
        with_second_image(json!("data:image/png;base64,Yg==")),
        with_second_image(json!({"name": "b.png"})),
        with_second_image(json!({"data": "", "name": "b.png"})),
        with_second_image(json!({"data": 7, "name": "b.png"})),
        with_second_image(json!({"data": "data:image/png;base64,Yg==", "name": null})),
        with_second_image(
            json!({"data": "data:image/png;base64,Yg==", "name": "b.png", "mimeType": 7}),
        ),
        with_second_image(
            json!({"data": "data:image/png;base64,Yg==", "name": "b.png", "mimeType": null}),
        ),
    ] {
        assert_eq!(
            decode(&json::stable_stringify(&payload)).unwrap_err(),
            "Stored input attachments are invalid",
            "{payload}"
        );
    }
}
