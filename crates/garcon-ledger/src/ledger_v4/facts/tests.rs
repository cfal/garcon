use garcon_contract::chat_types::{AssistantMessage, UserMessage};
use serde_json::json;

use super::*;
use crate::{contracts::LedgerUserInputDetail, input_submission::input_detail};

const AT: &str = "2026-01-01T00:00:00.000Z";

fn notice(detail: Value) -> LedgerRowData {
    LedgerRowData::Notice {
        message: "synthetic".into(),
        detail: LedgerNoticeDetail::Other(detail.into()),
    }
}

fn user_input(client_message_id: Option<&str>) -> LedgerUserInputDetail {
    input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: "synthetic".into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        Vec::new(),
        client_message_id.map(str::to_owned),
        false,
    )
}

#[test]
fn classifies_every_provider_activity_notice() {
    for kind in PROVIDER_ACTIVITY_NOTICES {
        let data = notice(json!({"type": kind}));
        assert!(RowFacts::of(&data, None).provider_activity, "{kind}");
    }
    for kind in NATIVE_RESULT_OUTCOME_NOTICES {
        for (flag, expected) in [
            (json!(true), true),
            (json!(false), false),
            (json!("true"), false),
            (json!(1), false),
            (Value::Null, false),
        ] {
            let data = notice(json!({"type": kind, "nativeResultInput": flag}));
            assert_eq!(
                RowFacts::of(&data, None).provider_activity,
                expected,
                "{kind} {flag}"
            );
        }
    }
    for (reason, expected) in [(json!("disabled"), true), (json!("other"), false)] {
        let data = notice(json!({"type": "chat-id-discovery-failure", "reason": reason}));
        assert_eq!(RowFacts::of(&data, None).provider_activity, expected);
    }
    for detail in [
        json!({}),
        json!({"type": 7}),
        json!({"type": "preamble-application"}),
    ] {
        assert!(!RowFacts::of(&notice(detail), None).provider_activity);
    }
}

#[test]
fn classifies_rows_by_kind() {
    let session = LedgerRowData::Session {
        detail: garcon_interface::producer::AgentEstablishedSession {
            agent_session_id: "session".into(),
            native_session: None,
            native_seed_receipt: None,
        },
    };
    let facts = RowFacts::of(&session, None);
    assert!(facts.session && facts.provider_activity);
    assert_eq!(facts.activity_marker, None);

    let assistant = LedgerRowData::ProviderRow {
        message: ChatMessage::Assistant(AssistantMessage {
            timestamp: AT.into(),
            content: "reply".into(),
            questions: None,
        }),
    };
    let facts = RowFacts::of(&assistant, None);
    assert!(facts.provider_activity && !facts.session);
    assert_eq!(facts.activity_marker, None);

    let user_row = LedgerRowData::ProviderRow {
        message: ChatMessage::User(UserMessage {
            timestamp: AT.into(),
            content: "native".into(),
            images: None,
            metadata: None,
            presentation: None,
        }),
    };
    assert_eq!(
        RowFacts::of(&user_row, None).activity_marker,
        Some(ActivityMarker::Reset)
    );

    for (origin, provider) in [(RunOrigin::Provider, true), (RunOrigin::Core, false)] {
        let ended = LedgerRowData::RunEnded {
            outcome: RunOutcome::Failed,
            origin,
            error: None,
        };
        let facts = RowFacts::of(&ended, None);
        assert_eq!(facts.provider_activity, provider);
        assert_eq!(
            facts.activity_marker,
            Some(ActivityMarker::Ended(RunOutcome::Failed))
        );
    }

    let anonymous = LedgerRowData::UserInput {
        detail: user_input(None),
    };
    let facts = RowFacts::of(&anonymous, None);
    assert!(facts.provider_activity);
    assert_eq!(facts.submission, None);
    assert_eq!(facts.activity_marker, Some(ActivityMarker::Reset));

    let submitted = LedgerRowData::UserInput {
        detail: user_input(Some("client")),
    };
    let facts = RowFacts::of(&submitted, Some("client"));
    assert!(!facts.provider_activity);
    assert_eq!(facts.submission, Some("client"));
}

#[test]
fn indexes_ticket_outcomes_only_with_a_view_and_integral_ordinal() {
    let cases = [
        (
            json!({"type": "ticket-command-outcome", "requestViewId": "view", "requestOrdinal": 4}),
            Some(TicketOutcomeKey {
                request_view_id: "view",
                request_ordinal: 4,
            }),
        ),
        (
            json!({"type": "ticket-command-outcome", "requestViewId": "view", "requestOrdinal": 4.0}),
            Some(TicketOutcomeKey {
                request_view_id: "view",
                request_ordinal: 4,
            }),
        ),
        (
            json!({"type": "ticket-command-outcome", "requestViewId": "view", "requestOrdinal": 4.5}),
            None,
        ),
        (
            json!({"type": "ticket-command-outcome", "requestViewId": "view", "requestOrdinal": "4"}),
            None,
        ),
        (
            json!({"type": "ticket-command-outcome", "requestViewId": 3, "requestOrdinal": 4}),
            None,
        ),
        (
            json!({"type": "agent-start-outcome", "requestViewId": "view", "requestOrdinal": 4}),
            None,
        ),
    ];
    for (detail, expected) in cases {
        let data = notice(detail.clone());
        assert_eq!(
            RowFacts::of(&data, None).ticket_outcome,
            expected,
            "{detail}"
        );
    }
}

#[test]
fn indexes_preamble_boundaries_with_their_revision() {
    let boundaries = [
        (
            PendingPreambleBoundary::NewChat {
                ownership_epoch: "epoch".into(),
            },
            "new-chat",
            None,
        ),
        (
            PendingPreambleBoundary::Fork {
                ownership_epoch: "epoch".into(),
            },
            "fork",
            None,
        ),
        (
            PendingPreambleBoundary::Continuation {
                ownership_epoch: "epoch".into(),
            },
            "continuation",
            None,
        ),
        (
            PendingPreambleBoundary::AgentSwitch {
                ownership_epoch: "epoch".into(),
            },
            "agent-switch",
            None,
        ),
        (
            PendingPreambleBoundary::SelectionChange {
                ownership_epoch: "epoch".into(),
                selection_revision: 9,
            },
            "selection-change",
            Some(9),
        ),
    ];
    for (boundary, kind, selection_revision) in boundaries {
        let serialized = serde_json::to_value(&boundary).unwrap();
        assert_eq!(serialized["kind"], kind);
        let mut detail = user_input(Some("client"));
        detail.preamble_boundary = Some(boundary);
        let data = LedgerRowData::UserInput { detail };
        assert_eq!(
            RowFacts::of(&data, Some("client")).preamble_boundary,
            Some(PreambleBoundaryKey {
                kind,
                ownership_epoch: "epoch",
                selection_revision,
            })
        );
    }
}
