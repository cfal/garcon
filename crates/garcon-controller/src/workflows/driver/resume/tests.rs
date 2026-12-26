use super::*;
use garcon_contract::{chat_modes::PermissionMode, script_permissions::ScriptPermissions};
use garcon_stores::workflows::records::AttemptReservation;
use serde_json::json;

#[test]
fn resume_routes_match_the_original_non_bypass_attempt() {
    let original = WorkflowSettings {
        executor_id: Some("local".into()),
        model: Some("first".into()),
        api_provider_id: Some("provider".into()),
        provider_revision: Some(1),
        permission_mode: Some(PermissionMode::Default),
        script_permissions: Some(garcon_contract::script_permissions::ScriptLimit::Preset(
            garcon_contract::script_permissions::ScriptPreset::Off,
        )),
        ..Default::default()
    };
    assert!(original.same_destination_within_permissions(&original));
    for changed in [
        WorkflowSettings {
            model: Some("second".into()),
            ..original.clone()
        },
        WorkflowSettings {
            provider_revision: Some(2),
            ..original.clone()
        },
        WorkflowSettings {
            executor_id: Some("remote".into()),
            ..original.clone()
        },
        WorkflowSettings {
            permission_mode: Some(PermissionMode::AcceptEdits),
            ..original.clone()
        },
    ] {
        assert!(!original.same_destination_within_permissions(&changed));
    }
    let broader = WorkflowSettings {
        script_permissions: Some(serde_json::from_value(json!("privileged")).unwrap()),
        ..original.clone()
    };
    let custom = WorkflowSettings {
        script_permissions: Some(serde_json::from_value(json!({"rules":{}})).unwrap()),
        ..original.clone()
    };
    assert!(custom.same_destination_within_permissions(&custom));
    assert!(broader.same_destination_within_permissions(&custom));
    assert!(!original.same_destination_within_permissions(&broader));
    assert!(broader.same_destination_within_permissions(&original));
}

#[test]
fn matching_retry_settings_require_concrete_bypass_for_approval() {
    let mut settings = WorkflowSettings {
        executor_id: Some("local".into()),
        project_path: Some("/project".into()),
        agent_id: Some("agent".into()),
        model: Some("model".into()),
        ..Default::default()
    };
    for mode in [None, Some(PermissionMode::Default)] {
        settings.permission_mode = mode;
        assert!(settings.same_destination_within_permissions(&settings));
        assert!(!settings.covers_bypass(&settings));
    }
    settings.permission_mode = Some(PermissionMode::BypassPermissions);
    assert!(settings.covers_bypass(&settings));
    settings.project_path = None;
    assert!(settings.same_destination_within_permissions(&settings));
    assert!(!settings.covers_bypass(&settings));
}

#[test]
fn retries_allow_narrowing_an_executor_setting_but_never_widen() {
    let original = WorkflowSettings {
        script_permissions: Some(
            serde_json::from_value(json!({"rules":{"read_tickets":"allow"}})).unwrap(),
        ),
        ..Default::default()
    };
    let narrower = WorkflowSettings {
        script_permissions: Some(
            serde_json::from_value(json!({"rules":{"write_tickets":"deny","read_tickets":"deny"}}))
                .unwrap(),
        ),
        ..Default::default()
    };
    let absent = WorkflowSettings::default();
    assert!(original.same_destination_within_permissions(&original));
    assert!(original.same_destination_within_permissions(&narrower));
    assert!(!narrower.same_destination_within_permissions(&original));
    assert!(!original.same_destination_within_permissions(&absent));
    assert!(absent.same_destination_within_permissions(&original));
    let off = WorkflowSettings {
        script_permissions: Some(serde_json::from_value(json!("off")).unwrap()),
        ..Default::default()
    };
    assert!(absent.same_destination_within_permissions(&off));
    assert!(!off.same_destination_within_permissions(&absent));
    assert!(absent.same_destination_within_permissions(&absent));
}

#[test]
fn both_resume_modes_append_only_canonical_workflow_input() {
    for blocking in [false, true] {
        let mut data = WorkflowData::from([
            ("blocking".into(), json!(blocking)),
            ("prompt".into(), json!("Continue.")),
        ]);
        assert_eq!(resume_prompt(&data).as_deref(), Some("Continue."));
        data.insert("data".into(), json!({"z":[{"b":null,"a":true}],"a":1}));
        assert_eq!(
            resume_prompt(&data).as_deref(),
            Some(
                r#"Continue.

Workflow input (JSON):
{"a":1,"z":[{"a":true,"b":null}]}"#
            )
        );
    }
    assert_eq!(resume_prompt(&WorkflowData::new()), None);
}

fn refused_attempts() -> (AttemptRef, [AttemptRecord; 3]) {
    use garcon_stores::workflows::records::AttemptStatus;
    let attempt = AttemptRef {
        run_id: "run".into(),
        operation_id: "resume".into(),
        number: 3,
        reservation: AttemptReservation {
            chat_id: Some("1700000000000001".into()),
            executor_id: "local".into(),
            turn_id: "turn".into(),
            request_id: "request".into(),
            client_message_id: "message".into(),
        },
    };
    let record = |number| AttemptRecord {
        number,
        operation_id: attempt.operation_id.clone(),
        reservation: Some(attempt.reservation.clone()),
        status: if number == 3 {
            AttemptStatus::Claimed
        } else {
            AttemptStatus::Failed
        },
        can_retry: false,
        can_abandon: false,
        outstanding_unknown: false,
        turn: None,
        resolved_settings: None,
        receipt: None,
        chat_confirmed: false,
        claimed_at: String::new(),
        settled_at: None,
        reason: None,
        late_outcome: None,
    };
    let history = [record(1), record(2), record(3)];
    (attempt, history)
}

#[test]
fn resume_retry_uses_intersected_chat_script_permissions() {
    let (attempt, mut history) = refused_attempts();
    let mut chat = garcon_chats::store::NewChatRegistryEntry::new(
        garcon_contract::chat_id::ChatId::parse_str("1700000000000001").unwrap(),
        "claude".into(),
        "synthetic-model".into(),
        "/synthetic/project".into(),
        garcon_contract::preambles::ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    )
    .entry;
    chat.chat_script_permissions = ScriptPermissions::OFF;
    let original = resume_settings(&chat);
    assert_eq!(
        original.script_permissions,
        Some(garcon_contract::script_permissions::ScriptLimit::Preset(
            garcon_contract::script_permissions::ScriptPreset::Off
        ))
    );
    let restricted = original.clone();
    history[0].resolved_settings = Some(original);
    chat.chat_script_permissions = ScriptPermissions::default();
    let widened = resume_settings(&chat);
    assert_eq!(widened.script_permissions, None);
    assert_eq!(retry_policy(&attempt, &widened, &history), None);
    history[0].resolved_settings = Some(widened);
    assert_eq!(
        retry_policy(&attempt, &restricted, &history),
        Some(ResumePolicy::default())
    );
}

#[test]
fn every_prior_executor_is_binding_even_when_resolution_failed() {
    let (attempt, mut history) = refused_attempts();
    let original = WorkflowSettings {
        executor_id: Some(attempt.reservation.executor_id.clone()),
        ..Default::default()
    };
    for index in [0, 1] {
        history[index].reservation.as_mut().unwrap().executor_id = "remote".into();
        assert_eq!(retry_policy(&attempt, &original, &history), None);
        history[index]
            .reservation
            .as_mut()
            .unwrap()
            .executor_id
            .clone_from(&attempt.reservation.executor_id);
    }
    assert_eq!(
        retry_policy(&attempt, &original, &history),
        Some(ResumePolicy::default())
    );
}

#[test]
fn the_first_resolved_provider_revision_binds_subsequent_retries() {
    let (attempt, mut history) = refused_attempts();
    let original = WorkflowSettings {
        api_provider_id: Some("provider".into()),
        ..Default::default()
    };
    history[0].resolved_settings = Some(original.clone());
    let resolved = WorkflowSettings {
        provider_revision: Some(7),
        ..original.clone()
    };
    assert!(
        retry_policy(&attempt, &original, &history)
            .unwrap()
            .accepts_resolution(&original, &resolved)
    );
    history[1].resolved_settings = Some(resolved.clone());
    let pinned = retry_policy(&attempt, &original, &history).unwrap();
    assert!(pinned.accepts_resolution(&original, &resolved));
    assert!(!pinned.accepts_resolution(
        &original,
        &WorkflowSettings {
            provider_revision: Some(8),
            ..resolved
        }
    ));
    assert!(!pinned.accepts_resolution(&original, &original));
}

#[test]
fn a_refused_retry_cannot_replace_the_original_chat_or_settings() {
    let (attempt, mut history) = refused_attempts();
    let original = WorkflowSettings {
        model: Some("first".into()),
        ..Default::default()
    };
    history[0].resolved_settings = Some(original.clone());
    assert_eq!(
        retry_policy(&attempt, &original, &history),
        Some(ResumePolicy::default())
    );
    history[0].receipt = Some(garcon_contract::workflows::WorkflowTurnReceipt {
        receipt_id: "receipt".into(),
        chat_id: "1700000000000001".into(),
        turn_id: "first".into(),
        kind: WorkflowTurnKind::Chat,
        delivery: WorkflowDelivery::Started,
    });
    assert_eq!(
        retry_policy(&attempt, &original, &history),
        Some(ResumePolicy {
            idle_only: true,
            ..Default::default()
        })
    );
    history[0].receipt = None;
    assert_eq!(retry_policy(&attempt, &original, &history[1..]), None);
    let changed = WorkflowSettings {
        model: Some("second".into()),
        ..original.clone()
    };
    assert_eq!(retry_policy(&attempt, &changed, &history), None);
    history[0].reservation.as_mut().unwrap().chat_id = Some("1700000000000002".into());
    assert_eq!(retry_policy(&attempt, &original, &history), None);
}
