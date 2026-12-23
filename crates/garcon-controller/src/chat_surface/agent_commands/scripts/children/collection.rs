use super::super::operations::Operations;
use super::*;
use futures::future::join_all;
use garcon_contract::{
    chat_row_contracts::CHAT_ROW_TITLE_MAX_CODE_POINTS,
    script::{
        SCRIPT_MAX_VALUE_BYTES, ScriptGetTurn, ScriptGetTurnResult, ScriptObject, ScriptReturn,
        ScriptRowStyle, ScriptValue, ScriptWatchTurns, script_fits_encoded,
    },
    script_result::{
        ScriptPersistStatus, ScriptResultEnvelope, ScriptUpdateKind, script_watch_aggregate_status,
    },
};
use std::future::Future;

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

async fn settled_turn(
    first: ScriptGetTurn,
    pending: impl Future<Output = Option<ScriptGetTurnResult>>,
    page: impl Fn(&ScriptGetTurn) -> Option<ScriptGetTurnResult>,
) -> ScriptGetTurnResult {
    let mut result = pending
        .await
        .unwrap_or_else(|| unknown(first.chat_id.clone(), first.turn_id.clone()));
    let mut text = result.text.take().unwrap_or_default();
    while result
        .next_offset
        .is_some_and(|_| text.len() < SCRIPT_MAX_VALUE_BYTES)
    {
        let next = ScriptGetTurn {
            offset: result.next_offset,
            limit_bytes: None,
            ..first.clone()
        };
        let Some(next) = page(&next).filter(|next| next.status != "unknown" && next.text.is_some())
        else {
            result.best_effort = true;
            break;
        };
        text.push_str(next.text.as_deref().unwrap_or_default());
        result.next_offset = next.next_offset;
    }
    result.text = (!text.is_empty()).then_some(text);
    result
}

fn watch_title(name: Option<String>) -> Option<String> {
    name.filter(|name| !garcon_js::trim(name).is_empty())
        .map(|name| name.chars().take(CHAT_ROW_TITLE_MAX_CODE_POINTS).collect())
}

#[derive(Clone)]
struct Member {
    result: ScriptGetTurnResult,
    title: Option<String>,
    archive_status: Option<&'static str>,
}

impl Member {
    fn redacted(&self) -> Self {
        Self {
            result: unknown(self.result.chat_id.clone(), self.result.turn_id.clone()),
            title: None,
            archive_status: None,
        }
    }

    fn text(&self, share: usize) -> Option<String> {
        self.result
            .text
            .as_deref()
            .map(|text| text[..text.floor_char_boundary(share)].to_owned())
    }

    fn value(&self, text: Option<String>) -> ScriptValue {
        let result = &self.result;
        let mut fields = ScriptObject::from([
            (
                "chat_id".into(),
                ScriptValue::String(result.chat_id.to_string()),
            ),
            (
                "turn_id".into(),
                ScriptValue::String(result.turn_id.clone()),
            ),
            ("status".into(), ScriptValue::String(result.status.clone())),
            ("best_effort".into(), ScriptValue::Bool(result.best_effort)),
        ]);
        if let Some(title) = &self.title {
            fields.insert("title".into(), ScriptValue::String(title.clone()));
        }
        if let Some(text) = text {
            if result.next_offset.is_some()
                || text.len() < result.text.as_deref().map_or(0, str::len)
            {
                fields.insert(
                    "next_offset".into(),
                    ScriptValue::Number((text.len() as u32).into()),
                );
            }
            fields.insert("text".into(), ScriptValue::String(text));
        }
        if let Some(status) = self.archive_status {
            fields.insert("archive_status".into(), ScriptValue::String(status.into()));
        }
        ScriptValue::Object(fields)
    }
}

fn cut(members: &[Member], share: usize) -> Vec<Option<String>> {
    members.iter().map(|member| member.text(share)).collect()
}

fn value(
    id: &str,
    reference: Option<&str>,
    members: &[Member],
    texts: &[Option<String>],
) -> ScriptValue {
    let mut object = ScriptObject::from([
        ("watch_id".into(), ScriptValue::String(id.to_owned())),
        (
            "turns".into(),
            ScriptValue::Array(
                members
                    .iter()
                    .zip(texts)
                    .map(|(member, text)| member.value(text.clone()))
                    .collect(),
            ),
        ),
    ]);
    if let Some(reference) = reference {
        object.insert("ref".into(), ScriptValue::String(reference.to_owned()));
    }
    ScriptValue::Object(object)
}

fn fitted_texts(id: &str, reference: Option<&str>, members: &[Member]) -> Vec<Option<String>> {
    let count = members
        .iter()
        .filter(|member| member.result.text.is_some())
        .count()
        .max(1);
    let mut share = usize::MAX;
    loop {
        let texts = cut(members, share);
        let fits = || {
            script_fits_encoded(
                &value(id, reference, members, &texts),
                SCRIPT_MAX_VALUE_BYTES,
            )
        };
        if fits() {
            return texts;
        }
        share = if share == usize::MAX {
            SCRIPT_MAX_VALUE_BYTES / count
        } else {
            share / 2
        };
    }
}

fn row_content(members: &[Member], texts: &[Option<String>]) -> String {
    members
        .iter()
        .zip(texts)
        .map(|(member, text)| {
            let text = text
                .as_deref()
                .filter(|text| !garcon_js::trim(text).is_empty());
            let body = match (member.result.status.as_str(), text) {
                ("completed", Some(text)) => text.to_owned(),
                ("completed", None) => "The turn completed without text.".into(),
                (_, Some(text)) => format!("The turn did not complete: {text}"),
                (_, None) => "The turn did not complete.".into(),
            };
            if members.len() < 2 {
                return body;
            }
            let heading = member
                .title
                .as_deref()
                .unwrap_or(member.result.chat_id.as_str());
            format!("## {heading}\n\n{body}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[expect(
    clippy::too_many_arguments,
    reason = "one watch reply binds its call, members, guards and row style"
)]
fn watch_reply(
    view: String,
    ordinal: u64,
    call_index: u32,
    id: String,
    reference: Option<String>,
    members: Vec<Member>,
    guards: Vec<ScriptDisclosureGuard>,
    row: Option<ScriptRowStyle>,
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
                    member.redacted()
                }
            })
            .collect::<Vec<_>>();
        let (status, code) = script_watch_aggregate_status(
            visible
                .iter()
                .map(|member| (member.result.status.as_str(), member.archive_status)),
        );
        let count = u32::try_from(visible.len()).ok()?;
        let (id, reference) = (id.as_str(), reference.as_deref());
        let texts = fitted_texts(id, reference, &visible);
        let row = row.as_ref().map(|style| WatchRow {
            id: id.to_owned(),
            style: style.clone(),
            content: row_content(&visible, &texts),
        });
        let result = ScriptResultEnvelope::success(
            view.clone(),
            ordinal,
            ScriptReturn::Value(value(id, reference, &visible, &texts)),
            ScriptPersistStatus::Unchanged,
        );
        let update = UpdateFacts {
            kind: ScriptUpdateKind::Watch,
            update_id: format!("watch:{call_index}"),
            status,
            count,
            code: code.map(str::to_owned),
        };
        let current: ScriptDisclosureGuard = Rc::new(move || included.iter().all(|guard| guard()));
        Some((result.to_control_input()?, update, row, current))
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
                let owner = self.clone();
                let origin = origin.clone();
                let request = ScriptGetTurn {
                    chat_id: turn.chat_id,
                    turn_id: turn.turn_id,
                    offset: None,
                    limit_bytes: Some(PREVIEW_BYTES),
                };
                let pending = tokio::time::timeout_at(
                    deadline,
                    self.turns.wait_for_script_turn(request.clone(), &signal),
                );
                async move {
                    let result =
                        settled_turn(request, async { pending.await.ok().flatten() }, |request| {
                            owner.turns.script_turn_page(request)
                        })
                        .await;
                    owner.wait_for_scripts(&result.chat_id, &origin).await;
                    Member {
                        result,
                        title: None,
                        archive_status: None,
                    }
                }
            })
            .collect::<Vec<_>>();
        let owner = self.clone();
        let archive = input.archive;
        let reference = input.reference.clone();
        let row = input.row_style();
        let ordinal = request.invocation.ordinal;
        let invocation_id = request.invocation.invocation_id.clone();
        let at = request.invocation.at.clone();
        let call_index = request.index;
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
                for member in &mut members {
                    member.title =
                        watch_title(owner.scope.settings.chat_name(&member.result.chat_id));
                }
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
                    call_index,
                    id,
                    reference,
                    members,
                    guards,
                    row,
                );
                if owner.stop.is_cancelled() {
                    return;
                }
                owner
                    .deliver(
                        origin,
                        invocation_id,
                        ordinal,
                        output,
                        at,
                        signal,
                        disclosure,
                    )
                    .await;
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
    use garcon_contract::cli_presentation::CliPresentation;
    use garcon_contract::script_result::{
        ScriptResultStatus, ScriptUpdateKind, parse_script_result_control,
    };

    fn chat() -> ChatId {
        ChatId::parse_str("1783725900000123").unwrap()
    }

    fn member(turn: &str, status: &str, text: Option<&str>) -> Member {
        Member {
            result: ScriptGetTurnResult {
                status: status.into(),
                text: text.map(str::to_owned),
                best_effort: false,
                ..unknown(chat(), turn.into())
            },
            title: Some(turn.into()),
            archive_status: None,
        }
    }

    fn reply(
        reference: Option<&str>,
        members: Vec<Member>,
        row: Option<ScriptRowStyle>,
    ) -> WatchRenderer {
        let guards: Vec<ScriptDisclosureGuard> = members
            .iter()
            .map(|_| Rc::new(|| true) as ScriptDisclosureGuard)
            .collect();
        let Reply::Watch(render) = watch_reply(
            uuid::Uuid::new_v4().to_string(),
            1,
            0,
            "watch".into(),
            reference.map(str::to_owned),
            members,
            guards,
            row,
        ) else {
            panic!()
        };
        render
    }

    fn notice(content: &str) -> serde_json::Value {
        let frame = content
            .trim()
            .strip_prefix("<garcon-script-result>")
            .unwrap()
            .strip_suffix("</garcon-script-result>")
            .unwrap();
        garcon_js::json::from_str::<serde_json::Value>(frame).unwrap()["value"].clone()
    }

    fn row_style(presentation: CliPresentation) -> Option<ScriptRowStyle> {
        Some(ScriptRowStyle {
            presentation,
            title: Some("Children".into()),
            collapsed: true,
        })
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
                title: None,
                archive_status: Some("archived"),
            })
            .collect();
        let Reply::Watch(render) = watch_reply(
            uuid::Uuid::new_v4().to_string(),
            1,
            0,
            "watch".into(),
            None,
            members,
            vec![Rc::new(move || first.get()), Rc::new(|| true)],
            row_style(CliPresentation::Notice),
        ) else {
            panic!()
        };
        let (recorded, update, row, previous) = render().unwrap();
        assert_eq!(update.kind, ScriptUpdateKind::Watch);
        assert_eq!(update.status, ScriptResultStatus::Ok);
        assert_eq!(update.code, None);
        assert_eq!(update.count, 2);
        assert!(recorded.contains("answer-first"));
        let chat = chat().to_string();
        assert_eq!(
            row.map(|row| (row.style, row.content)),
            Some((
                row_style(CliPresentation::Notice).unwrap(),
                format!("## {chat}\n\nanswer-first\n\n## {chat}\n\nanswer-second")
            ))
        );
        allowed.set(false);
        assert!(!previous());
        let (delivered, update, row, current) = render().unwrap();
        assert!(current());
        assert_eq!(update.status, ScriptResultStatus::Unknown);
        assert_eq!(update.code.as_deref(), Some("WATCH_RESULT_UNKNOWN"));
        assert!(!delivered.contains("answer-first"));
        assert!(delivered.contains("answer-second"));
        assert!(delivered.contains("unknown"));
        assert_eq!(delivered.matches("archived").count(), 1);
        assert!(delivered.find("first").unwrap() < delivered.find("second").unwrap());
        let lost = "## 1783725900000123\n\nThe turn did not complete.";
        assert_eq!(
            row.map(|row| row.content),
            Some(format!("{lost}\n\n## 1783725900000123\n\nanswer-second"))
        );
    }

    #[test]
    fn watch_row_names_each_child_and_says_when_a_turn_did_not_complete() {
        let members = vec![
            member("design", "completed", Some("Design answer")),
            member("testing", "failed", Some("Synthetic failure")),
            member("review", "interrupted", None),
        ];
        let styled = reply(None, members.clone(), row_style(CliPresentation::Info))().unwrap();
        let row = styled.2;
        assert_eq!(
            row.map(|row| (row.style.presentation, row.style.collapsed, row.content)),
            Some((
                CliPresentation::Info,
                true,
                [
                    "## design\n\nDesign answer",
                    "## testing\n\nThe turn did not complete: Synthetic failure",
                    "## review\n\nThe turn did not complete.",
                ]
                .join("\n\n")
            ))
        );
        assert!(reply(None, members.clone(), None)().unwrap().2.is_none());
        for (status, text, content) in [
            ("completed", Some("Design answer"), "Design answer"),
            ("completed", None, "The turn completed without text."),
            (
                "completed",
                Some(" \n "),
                "The turn completed without text.",
            ),
            (
                "failed",
                Some("Synthetic failure"),
                "The turn did not complete: Synthetic failure",
            ),
            ("failed", Some("\t"), "The turn did not complete."),
            ("interrupted", None, "The turn did not complete."),
        ] {
            let single = reply(
                None,
                vec![member("design", status, text)],
                row_style(CliPresentation::Notice),
            );
            assert_eq!(
                single().unwrap().2.map(|row| row.content),
                Some(content.into())
            );
        }
    }

    #[test]
    fn long_results_take_an_equal_share_and_say_where_to_continue() {
        for (text, complete) in [
            ("x".repeat(600), true),
            ("a\"界\n\u{1}".repeat(12_000), false),
        ] {
            let members: Vec<Member> = (0..2)
                .map(|index| member(&format!("turn-{index}"), "completed", Some(&text)))
                .collect();
            let (content, _, row, _) =
                reply(None, members, row_style(CliPresentation::Notice))().unwrap();
            assert!(parse_script_result_control(&content).is_some());
            let entries = notice(&content)["turns"].as_array().unwrap().clone();
            let lengths: Vec<usize> = entries
                .iter()
                .map(|entry| entry["text"].as_str().unwrap().len())
                .collect();
            assert_eq!(lengths[0], lengths[1]);
            assert_eq!(lengths[0] == text.len(), complete);
            for entry in &entries {
                assert_eq!(entry.get("next_offset").is_some(), !complete);
                if !complete {
                    assert_eq!(entry["next_offset"].as_u64(), Some(lengths[0] as u64));
                }
            }
            let sections: Vec<String> = entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    format!("## turn-{index}\n\n{}", entry["text"].as_str().unwrap())
                })
                .collect();
            assert_eq!(row.map(|row| row.content), Some(sections.join("\n\n")));
        }
    }

    #[test]
    fn titles_are_clipped_and_leave_room_for_the_texts() {
        assert_eq!(watch_title(None), None);
        assert_eq!(watch_title(Some(" \n ".into())), None);
        let title = watch_title(Some("t".repeat(300))).unwrap();
        assert_eq!(title.chars().count(), 120);
        let members: Vec<Member> = (0..16)
            .map(|index| Member {
                title: Some(title.clone()),
                ..member(
                    &format!("turn-{index}"),
                    "completed",
                    Some(&"x".repeat(70_000)),
                )
            })
            .collect();
        let (content, _, row, _) =
            reply(None, members, row_style(CliPresentation::Notice))().unwrap();
        assert!(parse_script_result_control(&content).is_some());
        let entries = notice(&content)["turns"].as_array().unwrap().clone();
        for entry in &entries {
            assert_eq!(entry["title"].as_str().unwrap().chars().count(), 120);
            assert!(entry["text"].as_str().unwrap().len() > 1000);
        }
        assert_eq!(row.map(|row| row.content.matches(&title).count()), Some(16));
    }

    #[tokio::test]
    async fn a_turn_is_read_completely_as_soon_as_it_settles() {
        let first = ScriptGetTurn {
            chat_id: chat(),
            turn_id: "early".into(),
            offset: None,
            limit_bytes: Some(PREVIEW_BYTES),
        };
        let preview = ScriptGetTurnResult {
            status: "completed".into(),
            text: Some("x".repeat(480)),
            next_offset: Some(480),
            best_effort: false,
            ..unknown(chat(), "early".into())
        };
        let rest = "y".repeat(30_000);
        let offsets = std::cell::RefCell::new(Vec::new());
        let settled = settled_turn(
            first.clone(),
            std::future::ready(Some(preview.clone())),
            |request| {
                offsets.borrow_mut().push(request.offset);
                Some(ScriptGetTurnResult {
                    text: Some(rest.clone()),
                    next_offset: None,
                    ..preview.clone()
                })
            },
        )
        .await;
        assert_eq!(offsets.into_inner(), [Some(480)]);
        assert_eq!(settled.text, Some(format!("{}{rest}", "x".repeat(480))));
        assert_eq!(
            (
                settled.status.as_str(),
                settled.next_offset,
                settled.best_effort
            ),
            ("completed", None, false)
        );
        for later in [
            ScriptGetTurnResult {
                status: "unknown".into(),
                ..unknown(chat(), "early".into())
            },
            ScriptGetTurnResult {
                status: "completed".into(),
                ..unknown(chat(), "early".into())
            },
        ] {
            let settled = settled_turn(
                first.clone(),
                std::future::ready(Some(preview.clone())),
                |_| Some(later.clone()),
            )
            .await;
            assert_eq!(settled.text.as_deref().map(str::len), Some(480));
            assert_eq!(
                (settled.next_offset, settled.best_effort),
                (Some(480), true),
                "{}",
                later.status
            );
        }
        let missing =
            settled_turn(first.clone(), std::future::ready(Some(preview)), |_| None).await;
        assert_eq!(
            (missing.next_offset, missing.best_effort),
            (Some(480), true)
        );
        let lost = settled_turn(first, std::future::ready(None), |_| None).await;
        assert_eq!((lost.status.as_str(), lost.best_effort), ("unknown", true));
    }

    #[test]
    fn watch_update_status_derives_from_disclosure_filtered_member_outcomes() {
        let update_for = |statuses: [&str; 2]| {
            let members = statuses
                .into_iter()
                .enumerate()
                .map(|(index, status)| member(&format!("turn-{index}"), status, None))
                .collect();
            reply(None, members, None)().unwrap().1
        };
        let ok = update_for(["completed", "completed"]);
        assert_eq!((ok.status, ok.code), (ScriptResultStatus::Ok, None));
        let failed = update_for(["completed", "failed"]);
        assert_eq!(
            (failed.status, failed.code.as_deref()),
            (ScriptResultStatus::Error, Some("WATCH_MEMBER_FAILED"))
        );
        let interrupted = update_for(["completed", "interrupted"]);
        assert_eq!(
            (interrupted.status, interrupted.code.as_deref()),
            (ScriptResultStatus::Error, Some("WATCH_MEMBER_FAILED"))
        );
        for status in ["unknown", "running", "other"] {
            let uncertain = update_for(["failed", status]);
            assert_eq!(
                (uncertain.status, uncertain.code.as_deref()),
                (ScriptResultStatus::Unknown, Some("WATCH_RESULT_UNKNOWN")),
                "{status}"
            );
        }
    }

    #[test]
    fn unconfirmed_archive_marks_watch_unknown_over_completed_or_failed_members() {
        let update_for = |members: [(&str, Option<&'static str>); 2]| {
            let members = members
                .into_iter()
                .enumerate()
                .map(|(index, (status, archive_status))| Member {
                    archive_status,
                    ..member(&format!("turn-{index}"), status, None)
                })
                .collect();
            reply(None, members, None)().unwrap()
        };
        let (content, update, ..) = update_for([
            ("completed", Some("unconfirmed")),
            ("completed", Some("archived")),
        ]);
        assert_eq!(
            (update.status, update.code.as_deref()),
            (ScriptResultStatus::Unknown, Some("WATCH_RESULT_UNKNOWN"))
        );
        assert!(content.contains("unconfirmed"));
        assert!(content.contains("archived"));
        for failed in ["failed", "interrupted"] {
            let (_, update, ..) = update_for([
                (failed, Some("archived")),
                ("completed", Some("unconfirmed")),
            ]);
            assert_eq!(
                (update.status, update.code.as_deref()),
                (ScriptResultStatus::Unknown, Some("WATCH_RESULT_UNKNOWN")),
                "{failed}"
            );
        }
        let (_, update, ..) = update_for([
            ("completed", Some("skipped")),
            ("completed", Some("archived")),
        ]);
        assert_eq!((update.status, update.code), (ScriptResultStatus::Ok, None));
    }

    #[test]
    fn aggregate_omits_absent_fields_and_preserves_provided_reference() {
        for reference in [None, Some("job")] {
            let result = unknown(chat(), "first".into());
            let expected = serde_json::to_value(&result).unwrap();
            let (content, _, row, _) = reply(
                reference,
                vec![Member {
                    result,
                    title: None,
                    archive_status: None,
                }],
                row_style(CliPresentation::Notice),
            )()
            .unwrap();
            assert!(parse_script_result_control(&content).is_some());
            let value = notice(&content);
            assert_eq!(value.get("ref").and_then(|item| item.as_str()), reference);
            assert_eq!(value["turns"][0], expected);
            assert_eq!(
                row.map(|row| row.content),
                Some("The turn did not complete.".into())
            );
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
        let members = vec![
            Member {
                result: first,
                title: Some("First child".into()),
                archive_status: Some("unconfirmed"),
            },
            Member {
                result: unknown(chat(), "second".into()),
                title: None,
                archive_status: Some("skipped"),
            },
        ];
        let (content, _, row, _) =
            reply(None, members, row_style(CliPresentation::Notice))().unwrap();
        assert!(parse_script_result_control(&content).is_some());
        assert!(content.find("first").unwrap() < content.find("second").unwrap());
        assert!(content.contains("unknown"));
        assert!(content.contains("unconfirmed"));
        assert!(content.contains("next_offset"));
        assert!(content.contains("First child"));
        assert_eq!(
            row.map(|row| row.content),
            Some(format!(
                "## First child\n\n{}\n\n## 1783725900000123\n\nThe turn did not complete.",
                "x".repeat(PREVIEW_BYTES as usize)
            ))
        );
    }
}
