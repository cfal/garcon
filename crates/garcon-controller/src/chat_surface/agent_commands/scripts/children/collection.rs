use super::super::operations::Operations;
use super::*;
use futures::future::join_all;
use garcon_contract::{
    script::{
        ScriptGetTurn, ScriptGetTurnResult, ScriptObject, ScriptReturn, ScriptValue,
        ScriptWatchTurns,
    },
    script_result::{ScriptPersistStatus, ScriptResultEnvelope},
};

const COLLECTION_TIMEOUT: Duration = Duration::from_secs(3600);
const PREVIEW_BYTES: u32 = 480;

fn unknown(chat_id: ChatId, turn_id: String) -> ScriptGetTurnResult {
    ScriptGetTurnResult {
        chat_id,
        turn_id,
        status: "unknown".into(),
        text: None,
        next_offset: None,
        best_effort: true,
    }
}

#[derive(Clone)]
struct Member {
    result: ScriptGetTurnResult,
    archive_status: Option<&'static str>,
}

impl Member {
    fn into_value(self) -> ScriptValue {
        let ScriptGetTurnResult {
            chat_id,
            turn_id,
            status,
            text,
            next_offset,
            best_effort,
        } = self.result;
        let mut fields = ScriptObject::from([
            ("chat_id".into(), ScriptValue::String(chat_id.to_string())),
            ("turn_id".into(), ScriptValue::String(turn_id)),
            ("status".into(), ScriptValue::String(status)),
            ("best_effort".into(), ScriptValue::Bool(best_effort)),
        ]);
        if let Some(text) = text {
            fields.insert("text".into(), ScriptValue::String(text));
        }
        if let Some(offset) = next_offset {
            fields.insert("next_offset".into(), ScriptValue::Number(offset.into()));
        }
        if let Some(status) = self.archive_status {
            fields.insert("archive_status".into(), ScriptValue::String(status.into()));
        }
        ScriptValue::Object(fields)
    }
}

fn aggregate(
    view: String,
    ordinal: u64,
    id: String,
    reference: Option<String>,
    members: Vec<Member>,
) -> Option<ReplyContent> {
    let mut value = ScriptObject::from([
        ("watch_id".into(), ScriptValue::String(id)),
        (
            "turns".into(),
            ScriptValue::Array(members.into_iter().map(Member::into_value).collect()),
        ),
    ]);
    if let Some(reference) = reference {
        value.insert("ref".into(), ScriptValue::String(reference));
    }
    let result = ScriptResultEnvelope::success(
        view,
        ordinal,
        ScriptReturn::Value(ScriptValue::Object(value)),
        ScriptPersistStatus::Unchanged,
    );
    let content = result.to_control_input()?;
    let (_, detail) = result.notice();
    Some(("Garcon Script watch", content.clone(), detail, content))
}

fn watch_reply(
    view: String,
    ordinal: u64,
    id: String,
    reference: Option<String>,
    members: Vec<Member>,
    guards: Vec<ScriptDisclosureGuard>,
) -> Reply {
    Reply::Watch(Rc::new(move || {
        let mut included = Vec::new();
        let visible = members
            .iter()
            .zip(&guards)
            .map(|(member, current)| {
                if current() {
                    included.push(current.clone());
                    member.clone()
                } else {
                    Member {
                        result: unknown(
                            member.result.chat_id.clone(),
                            member.result.turn_id.clone(),
                        ),
                        archive_status: None,
                    }
                }
            })
            .collect();
        let output = aggregate(
            view.clone(),
            ordinal,
            id.clone(),
            reference.clone(),
            visible,
        )?;
        let current: ScriptDisclosureGuard = Rc::new(move || included.iter().all(|guard| guard()));
        Some((output, current))
    }))
}

impl ChildReplies {
    pub(in crate::chat_surface::agent_commands::scripts) fn collect_turns(
        self: &Rc<Self>,
        request: &ScriptHostRequest<'_>,
        input: &ScriptWatchTurns,
        id: String,
        disclosure: ScriptDisclosureGuard,
        guards: Vec<ScriptDisclosureGuard>,
        operations: Operations,
    ) -> Option<Box<dyn FnOnce()>> {
        let permit = self
            .admission
            .clone()
            .try_acquire_many_owned(u32::try_from(input.turns.len()).ok()?)
            .ok()?;
        let origin = request.invocation.origin.clone();
        let signal = origin.reply_chain.lifetime().child_token();
        let cancel = signal.clone().drop_guard();
        let deadline = tokio::time::Instant::now() + COLLECTION_TIMEOUT;
        let waits = input
            .turns
            .iter()
            .cloned()
            .map(|turn| {
                let pending = self.turns.wait_for_script_turn(
                    ScriptGetTurn {
                        chat_id: turn.chat_id.clone(),
                        turn_id: turn.turn_id.clone(),
                        offset: None,
                        limit_bytes: Some(PREVIEW_BYTES),
                    },
                    &signal,
                );
                async move {
                    let result = tokio::time::timeout_at(deadline, pending)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| unknown(turn.chat_id, turn.turn_id));
                    Member {
                        result,
                        archive_status: None,
                    }
                }
            })
            .collect::<Vec<_>>();
        let owner = self.clone();
        let archive = input.archive;
        let reference = input.reference.clone();
        let ordinal = request.invocation.ordinal;
        let at = request.invocation.at.clone();
        Some(Box::new(move || {
            let tasks = owner.tasks.clone();
            tasks.spawn_local(async move {
                let _permit = permit;
                let _cancel = cancel;
                let mut members = tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => return,
                    () = signal.cancelled() => return,
                    () = origin.lifetime.cancelled() => return,
                    results = join_all(waits) => results,
                };
                if archive {
                    for (member, current) in members.iter_mut().zip(&guards) {
                        let origin_current = disclosure.clone();
                        let current = current.clone();
                        let authorized: ScriptDisclosureGuard =
                            Rc::new(move || origin_current() && current());
                        member.archive_status =
                            Some(operations.archive_member(&member.result, authorized).await);
                    }
                }
                let output = watch_reply(
                    origin.view_id.to_string(),
                    ordinal,
                    id,
                    reference,
                    members,
                    guards,
                );
                if owner.stop.is_cancelled() {
                    return;
                }
                owner.deliver(origin, output, at, signal, disclosure).await;
            });
        }))
    }

    pub(in crate::chat_surface::agent_commands::scripts) fn is_stopping(&self) -> bool {
        self.stop.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chat() -> ChatId {
        ChatId::parse_str("1783725900000123").unwrap()
    }

    #[test]
    fn lost_member_is_redacted_without_suppressing_other_turns() {
        let allowed = Rc::new(std::cell::Cell::new(true));
        let first = allowed.clone();
        let members = ["first", "second"]
            .into_iter()
            .map(|turn| Member {
                result: ScriptGetTurnResult {
                    status: "completed".into(),
                    text: Some(format!("answer-{turn}")),
                    best_effort: false,
                    ..unknown(chat(), turn.into())
                },
                archive_status: Some("archived"),
            })
            .collect();
        let Reply::Watch(render) = watch_reply(
            uuid::Uuid::new_v4().to_string(),
            1,
            "watch".into(),
            None,
            members,
            vec![Rc::new(move || first.get()), Rc::new(|| true)],
        ) else {
            panic!()
        };
        let ((_, _, _, recorded), previous) = render().unwrap();
        assert!(recorded.contains("answer-first"));
        allowed.set(false);
        assert!(!previous());
        let ((_, _, _, delivered), current) = render().unwrap();
        assert!(current());
        assert!(!delivered.contains("answer-first"));
        assert!(delivered.contains("answer-second"));
        assert!(delivered.contains("unknown"));
        assert_eq!(delivered.matches("archived").count(), 1);
        assert!(delivered.find("first").unwrap() < delivered.find("second").unwrap());
    }

    #[test]
    fn aggregate_omits_absent_fields_and_preserves_provided_reference() {
        for reference in [None, Some(String::from("job"))] {
            let result = unknown(chat(), "first".into());
            let expected = serde_json::to_value(&result).unwrap();
            let (_, _, _, content) = aggregate(
                uuid::Uuid::new_v4().to_string(),
                1,
                "watch".into(),
                reference.clone(),
                vec![Member {
                    result,
                    archive_status: None,
                }],
            )
            .unwrap();
            assert!(garcon_contract::script_result::parse_script_result_notice(&content).is_some());
            let frame = content
                .trim()
                .strip_prefix("<garcon-script-result>")
                .unwrap()
                .strip_suffix("</garcon-script-result>")
                .unwrap();
            let envelope: serde_json::Value = garcon_js::json::from_str(frame).unwrap();
            assert_eq!(
                envelope["value"]
                    .get("ref")
                    .map(|item| item.as_str().unwrap()),
                reference.as_deref()
            );
            assert_eq!(envelope["value"]["turns"][0], expected);
        }
    }

    #[test]
    fn partial_collection_records_one_parseable_ordered_result() {
        let first = ScriptGetTurnResult {
            status: "completed".into(),
            text: Some("x".repeat(PREVIEW_BYTES as usize)),
            next_offset: Some(PREVIEW_BYTES),
            ..unknown(chat(), "first".into())
        };
        let second = unknown(chat(), "second".into());
        let (_, recorded, _, content) = aggregate(
            uuid::Uuid::new_v4().to_string(),
            1,
            "watch".into(),
            None,
            vec![
                Member {
                    result: first,
                    archive_status: Some("unconfirmed"),
                },
                Member {
                    result: second,
                    archive_status: Some("skipped"),
                },
            ],
        )
        .unwrap();
        assert_eq!(recorded, content);
        assert!(garcon_contract::script_result::parse_script_result_notice(&content).is_some());
        assert!(content.find("first").unwrap() < content.find("second").unwrap());
        assert!(content.contains("unknown"));
        assert!(content.contains("unconfirmed"));
        assert!(content.contains("next_offset"));
    }
}
