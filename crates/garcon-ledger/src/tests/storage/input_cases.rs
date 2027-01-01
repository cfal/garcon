use crate::{
    codec::{EncodedLedgerDraft, encode_ledger_draft},
    contracts::{LedgerRowData, LedgerUserInputDetail, transcript_view_id},
    errors::LedgerCodecError,
    input_submission::input_detail,
    preamble_application::prepare_preamble_input,
    service::{AppendInput, TranscriptLedgerService},
};
use garcon_base::errors::{DiagnosticError, ErrorInput};
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::{
    chat_types::UserMessage,
    preamble_prefix::{PreamblePrefixFormat, PreamblePrefixReceipt},
    preambles::{
        PendingPreambleBoundary, Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter,
        PreambleTagMatchMode,
    },
};
use garcon_interface::diagnostics::diagnostic_error_code;
use garcon_js::json::from_slice;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::bulk_views::{initialize, store};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareInput {
    at: String,
    client_message_id: Option<String>,
    boundary: Option<PendingPreambleBoundary>,
    preambles: Vec<PreambleContent>,
}

#[derive(Deserialize)]
struct PreambleContent {
    id: String,
    title: String,
    content: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Prepared {
    detail: LedgerUserInputDetail,
    drafts: Vec<EncodedLedgerDraft>,
    provider_prefix: String,
}

fn user_message(at: &str, content: &str) -> UserMessage {
    UserMessage {
        timestamp: at.into(),
        content: content.into(),
        images: None,
        metadata: None,
        presentation: None,
    }
}

fn preamble(at: &str, id: String, title: String, content: String) -> Preamble {
    Preamble {
        id,
        built_in: false,
        created_at: at.into(),
        updated_at: at.into(),
        definition: PreambleDefinition {
            text_error: None,
            script: None,
            enabled: true,
            title,
            snippet_short_name: None,
            default_arguments: None,
            content,
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        },
    }
}

fn serialized(value: impl Serialize) -> Result<Value, CaseError> {
    let bytes =
        serde_json::to_vec(&value).map_err(|error| CaseError::undeliverable(error.to_string()))?;
    from_slice(&bytes).map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn error_case(error: Box<dyn std::error::Error>) -> CaseError {
    let name = match error.downcast_ref::<LedgerCodecError>() {
        Some(error) => error.diagnostic_metadata().name,
        None => diagnostic_error_code(ErrorInput::Error(error.as_ref())),
    };
    CaseError::new(name, error.to_string())
}

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    match function {
        "inputDetailFixture" => {
            let arg = |i: usize| text(function, args.get(i));
            let required = |i| arg(i)?.ok_or_else(|| CaseError::undeliverable("expected string"));
            let steer = args
                .get(3)
                .and_then(Value::as_bool)
                .ok_or_else(|| CaseError::undeliverable("expected steer flag"))?;
            serialized(input_detail(
                user_message(required(0)?, required(1)?),
                Vec::new(),
                arg(2)?.map(str::to_owned),
                steer,
            ))
        }
        "preparePreambleInputFixture" => {
            let input: PrepareInput =
                serde_json::from_value(unknown(function, args.first())?.into_owned())
                    .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let preambles = input
                .preambles
                .into_iter()
                .map(|item| preamble(&input.at, item.id, item.title, item.content))
                .collect::<Vec<_>>();
            let detail = input_detail(
                user_message(&input.at, "Synthetic prompt"),
                Vec::new(),
                input.client_message_id,
                false,
            );
            let prepared = prepare_preamble_input(
                "synthetic-chat",
                &input.at,
                &detail,
                input.boundary.as_ref(),
                &preambles,
            )
            .map_err(error_case)?;
            let drafts = prepared
                .drafts
                .iter()
                .map(encode_ledger_draft)
                .collect::<Result<_, _>>()
                .map_err(|error| error_case(Box::new(error)))?;
            serialized(Prepared {
                detail: prepared.detail,
                drafts,
                provider_prefix: prepared.provider_prefix,
            })
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn input_cases_match_bun() {
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/input"),
        dispatch,
    );
    assert_eq!(stats.passed, stats.total);
}

#[tokio::test]
async fn tlv5_preamble_02_commits_one_boundary_batch_and_rolls_back_a_refused_input() {
    LocalSet::new().run_until(preamble_boundary_batches()).await;
}

async fn preamble_boundary_batches() {
    const CHAT: &str = "1783725900000000";
    const AT: &str = "2026-01-01T00:00:00.000Z";
    const VIEW: &str = "boundary-view";
    const PREFIX: &str = concat!(
        "<garcon-preambles version=\"1\">\n",
        "Private marker \u{1f642} for 1783725900000000\n\nKeep {{chat_id}} literal.\n",
        "</garcon-preambles>\n\n<!-- garcon-preamble-input --> ",
    );
    let boundary = PendingPreambleBoundary::NewChat {
        ownership_epoch: "synthetic-epoch".into(),
    };
    let preambles = [
        preamble(
            AT,
            "first".into(),
            "First".into(),
            "Private marker \u{1f642} for {{chat_id}}".into(),
        ),
        preamble(
            AT,
            "second".into(),
            "Second".into(),
            "Keep \\{{chat_id}} literal.".into(),
        ),
    ];
    let receipt = PreamblePrefixReceipt {
        format: PreamblePrefixFormat::PreambleV1,
        code_unit_length: PREFIX.encode_utf16().count(),
        sha256: "81cc7df8e66b392205c310cc910bacdde7f836cb291c234935b780aaae2b6524".into(),
    };
    let detail = input_detail(
        user_message(AT, "Visible prompt"),
        vec![],
        Some("synthetic-input".into()),
        false,
    );
    let view = transcript_view_id(VIEW).unwrap();

    for (selected, refuse) in [
        (&preambles[..], false),
        (&[][..], false),
        (&preambles[..], true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let _pin = initialize(&store, CHAT, VIEW, &[]).await;
        let service = TranscriptLedgerService::new(store.clone(), Default::default());
        let db = Connection::open(root.path().join(CHAT).join("ledger-v4.sqlite")).unwrap();
        if refuse {
            db.execute_batch(
                "CREATE TRIGGER reject_boundary_input BEFORE INSERT ON transcript_rows
                 WHEN NEW.kind = 'user-input' BEGIN
                 SELECT RAISE(ABORT, 'synthetic boundary write refusal'); END;",
            )
            .unwrap();
        }
        let result = service.append_input_and_compose(
            CHAT,
            AppendInput {
                view_id: &view,
                detail: &detail,
                excluded_ordinals: None,
                preamble_boundary: Some(&boundary),
                preambles: selected,
            },
        );
        if refuse {
            let error = result.unwrap_err();
            assert!(
                std::iter::successors(Some(error.as_ref()), |cause| (*cause).source()).any(
                    |cause| cause
                        .to_string()
                        .contains("synthetic boundary write refusal")
                ),
                "{error:?}"
            );
            let persisted: i64 = db
                .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                persisted, 0,
                "refused input must not leave its application notice"
            );
            continue;
        }

        let result = result.unwrap();
        assert!(result.inserted);
        let rows = store.current_rows(CHAT).unwrap();
        assert_eq!(rows, result.committed_rows);
        let expected = if selected.is_empty() {
            vec![(1, "user-input")]
        } else {
            assert_eq!(result.provider_prefix, PREFIX);
            assert_eq!(
                json!(rows[0])["detail"],
                json!({
                    "type": "preamble-application",
                    "preambles": [{"id":"first","title":"First"}, {"id":"second","title":"Second"}],
                })
            );
            vec![(1, "notice"), (2, "user-input")]
        };
        assert_eq!(
            rows.iter()
                .map(|row| (row.ordinal, row.data.kind()))
                .collect::<Vec<_>>(),
            expected
        );
        let LedgerRowData::UserInput { detail: stored } = &rows.last().unwrap().data else {
            panic!("missing durable boundary input");
        };
        assert_eq!(stored.message, detail.message);
        assert_eq!(stored.preamble_boundary.as_ref(), Some(&boundary));
        assert_eq!(
            stored.preamble_prefix_receipt.as_ref(),
            (!selected.is_empty()).then_some(&receipt)
        );
        assert!(
            service
                .has_preamble_boundary_proof(CHAT, &boundary)
                .unwrap()
        );
        if selected.is_empty() {
            assert!(result.provider_prefix.is_empty());
        }
        let payloads: String = db
            .query_row(
                "SELECT group_concat(payload_json) FROM transcript_rows",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!payloads.contains("Private marker"));
        assert!(!payloads.contains("Keep {{chat_id}} literal."));
    }
}
