use super::*;
use garcon_contract::script::ScriptValue;
use garcon_stores::error::StoreError;
use garcon_stores::preambles::{errors::preamble_refusal, store::data::DataChange};

fn display(value: Option<&ScriptValue>) -> Result<String, serde_json::Error> {
    let Some(value) = value else {
        return Ok("Absent".into());
    };
    let mut visible = String::new();
    for c in serde_json::to_string(value)?.chars() {
        if c == '\u{7f}'
            || !c.is_ascii()
                && (c.escape_debug().count() > 1
                    || c.is_whitespace()
                    || matches!(c, '\u{115f}'|'\u{1160}'|'\u{2800}'|'\u{3164}'|'\u{ffa0}'|'\u{fe00}'..='\u{fe0f}'|'\u{e0000}'..='\u{e01ef}'))
        {
            for unit in c.encode_utf16(&mut [0; 2]) {
                visible.push_str(&format!("\\u{unit:04X}"));
            }
        } else {
            visible.push(c);
        }
    }
    Ok(visible)
}

fn write_failure(
    cause: StoreError,
    index: u32,
    function: &str,
) -> (ScriptEffectStatus, ScriptResultError) {
    let unknown = match &cause {
        StoreError::Join(_) => true,
        StoreError::Write(error) => {
            matches!(error.as_ref(),garcon_base::json_file_store::WriteFileError::Atomic(write) if write.renamed)
        }
        _ => false,
    };
    let cause: Box<dyn std::error::Error> = cause.into();
    if unknown {
        return (
            ScriptEffectStatus::Unknown,
            error(
                index,
                function,
                "PREAMBLE_DATA_UNKNOWN",
                "Check the preamble data before retrying the write.",
            ),
        );
    }
    let failure = match preamble_refusal(cause.as_ref()) {
        Some(reason) => error(index, function, reason.code, reason.message),
        None => error(
            index,
            function,
            "PREAMBLE_DATA_WRITE_FAILED",
            "Could not write the preamble data.",
        ),
    };
    (ScriptEffectStatus::Rejected, failure)
}

fn approval_mode(
    sender: &MessageSender,
    profile: ScriptTurnProfile,
) -> Result<ScriptApprovalMode, ScriptPolicyError> {
    if sender.comparison_mode == PermissionMode::BypassPermissions {
        Ok(ScriptApprovalMode::Policy)
    } else if profile == ScriptTurnProfile::Interactive {
        Ok(ScriptApprovalMode::Once)
    } else {
        Err(ScriptPolicyError::PermissionDenied(Some(
            DenialCause::TurnProfile,
        )))
    }
}

impl Operations {
    pub(super) async fn change_preamble_data(
        &self,
        request: &ScriptHostRequest<'_>,
        id: &str,
        key: &str,
        value: Option<&ScriptValue>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let refuse = || {
            error(
                request.index,
                function,
                "PREAMBLE_DATA_REFUSED",
                "This preamble cannot change that key.",
            )
        };
        let snapshot = request.preamble.ok_or_else(refuse)?;
        let expected = snapshot.values.get(key);
        let rules = vec![ScriptPermissionKey::PreambleData];
        let source = self.preflight(request, &rules)?;
        let sender = MessageSender::capture(&self.scope, &source.chat_id).ok_or_else(refuse)?;
        let mode = approval_mode(&sender, source.profile).map_err(|cause| {
            let failure = policy_error(request.index, function, cause);
            record_denial(request, &failure, cause);
            failure
        })?;
        let current = self.scope.preambles.preamble_values(id).await;
        self.check_request(request)?;
        if MessageSender::capture(&self.scope, &source.chat_id).as_ref() != Some(&sender) {
            return Err(refuse());
        }
        let title = self.preamble_title(request, id)?;
        let current = current.map_err(|_| {
            error(
                request.index,
                function,
                "PREAMBLE_DATA_UNAVAILABLE",
                &format!("Cannot read data for preamble {title:?}. Check it in Settings."),
            )
        })?;
        if current.get(key) != expected {
            return Err(error(
                request.index,
                function,
                "PREAMBLE_DATA_CHANGED",
                &format!("Preamble key {key:?} changed."),
            ));
        }
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(&request.call, expected, &sender, &title))
                .map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                workflow: None,
                summary: format!("Change data for {title} across all chats"),
                details: vec![
                    format!(
                        "Key: {}",
                        display(Some(&ScriptValue::String(key.into()))).map_err(|_| refuse())?
                    ),
                    format!("Old value: {}", display(expected).map_err(|_| refuse())?),
                    format!("New value: {}", display(value).map_err(|_| refuse())?),
                ],
            },
        };
        let permit = self
            .ask_with_mode(request, &source, &operation, mode)
            .await?;
        self.check_request(request)?;
        let disclosure = self.recheck_approval(request, permit, &operation)?;
        if self.preamble_title(request, id)? != title {
            return Err(error(
                request.index,
                function,
                "PREAMBLE_DATA_CHANGED",
                "The preamble was renamed. Check completed effects before retrying.",
            ));
        }
        let change = DataChange::Write {
            key: key.into(),
            value: value.cloned(),
            expected: expected.cloned(),
            chat_id: Some(source.chat_id),
        };
        let guard = self.preamble_guard(request, sender, disclosure.clone(), id.to_owned(), title);
        let (status, answer) = match self
            .scope
            .preambles
            .guarded_data(id.into(), change, guard)
            .await
        {
            Ok(_) => (
                ScriptEffectStatus::Accepted,
                Ok(ScriptCallResult::PreambleData {}),
            ),
            Err(cause) => {
                let (status, failure) = write_failure(cause, request.index, function);
                (status, Err(failure))
            }
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(ScriptEffect::Workspace {
                run_id: None,
                call_index: request.index,
                operation: request.call.function(),
                status,
            }),
            disclosure: Some(disclosure),
            after_result: None,
        })
    }

    fn preamble_title(
        &self,
        request: &ScriptHostRequest<'_>,
        id: &str,
    ) -> Result<String, ScriptResultError> {
        let changed = |message: &str| {
            error(
                request.index,
                function_name(&request.call),
                "PREAMBLE_DATA_CHANGED",
                message,
            )
        };
        let library = request
            .invocation
            .origin
            .libraries
            .as_ref()
            .and_then(|libraries| libraries.iter().find(|library| library.id == id))
            .ok_or_else(|| changed("The preamble is no longer selected."))?;
        self.scope
            .preambles
            .data_access(library)
            .map_err(|message| changed(&message))?
            .map(|access| access.title)
            .ok_or_else(|| changed("The preamble no longer uses stored data."))
    }

    fn preamble_guard(
        &self,
        request: &ScriptHostRequest<'_>,
        sender: MessageSender,
        disclosure: ScriptDisclosureGuard,
        id: String,
        title: String,
    ) -> ScriptDisclosureGuard {
        let scope = self.scope.clone();
        let signal = request.signal.clone();
        let deadline = request.budget.deadline();
        let prior = request.prior_disclosure.clone();
        let origin = request.invocation.origin.clone();
        let setting = matches!(request.call, ScriptCall::SetPreambleData { .. });
        Rc::new(move || {
            !signal.is_cancelled()
                && Instant::now() < deadline
                && prior()
                && disclosure()
                && scope.is_current(&origin)
                && MessageSender::capture(&scope, &sender.chat_id).as_ref() == Some(&sender)
                && origin.libraries.as_ref().is_some_and(|libraries| {
                    libraries
                        .iter()
                        .find(|library| library.id == id)
                        .and_then(|library| scope.preambles.data_access(library).ok().flatten())
                        .is_some_and(|access| {
                            access.title == title
                                && if setting { access.sets } else { access.deletes }
                        })
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_lost_write_join_is_unknown_and_io_before_rename_is_rejected() {
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let (status, failure) =
            write_failure(task.await.unwrap_err().into(), 0, "set_preamble_data");
        assert_eq!(status, ScriptEffectStatus::Unknown);
        assert_eq!(failure.code, "PREAMBLE_DATA_UNKNOWN");
        let (status, failure) = write_failure(
            std::io::Error::other("synthetic").into(),
            0,
            "set_preamble_data",
        );
        assert_eq!(status, ScriptEffectStatus::Rejected);
        assert_eq!(failure.code, "PREAMBLE_DATA_WRITE_FAILED");
    }

    #[tokio::test]
    async fn atomic_write_status_depends_on_whether_the_rename_finished() {
        use garcon_base::json_file_store::{
            FileAccess, JsonFileStore,
            testing::{fail_directory_sync, hold_rename},
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("data.json");
        let files = JsonFileStore::default();
        let write = || files.write_file_atomic(&path, b"{}", FileAccess::OwnerOnly);
        let gate = hold_rename(&path, 0);
        let (result, ()) = tokio::join!(write(), async {
            gate.entered.await.unwrap();
            gate.release
                .send(Err(std::io::Error::other("synthetic")))
                .unwrap();
        });
        let (status, failure) = write_failure(result.unwrap_err().into(), 0, "set_preamble_data");
        assert_eq!(
            (status, failure.code.as_str()),
            (ScriptEffectStatus::Rejected, "PREAMBLE_DATA_WRITE_FAILED")
        );
        let _fault = fail_directory_sync(root.path());
        let (status, failure) =
            write_failure(write().await.unwrap_err().into(), 0, "set_preamble_data");
        assert_eq!(
            (status, failure.code.as_str()),
            (ScriptEffectStatus::Unknown, "PREAMBLE_DATA_UNKNOWN")
        );
    }

    #[test]
    fn approval_escapes_invisible_text() {
        let value = ScriptValue::String("a\u{200b}\u{202e}\u{e0061}".into());
        assert_eq!(
            display(Some(&value)).unwrap(),
            r#""a\u200B\u202E\uDB40\uDC61""#
        );
    }

    #[test]
    fn only_agents_running_their_own_tools_in_bypass_can_use_allow() {
        use PermissionMode::*;
        use garcon_contract::agents::DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID;
        for (agent, mode, expected) in [
            ("claude", Default, ScriptApprovalMode::Once),
            ("claude", Plan, ScriptApprovalMode::Once),
            ("claude", BypassPermissions, ScriptApprovalMode::Policy),
            (
                DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
                BypassPermissions,
                ScriptApprovalMode::Once,
            ),
        ] {
            let sender = MessageSender {
                chat_id: ChatId::parse_str("1700000000000001").unwrap(),
                ownership_epoch: "synthetic".into(),
                permission_mode: mode,
                comparison_mode: comparison_mode(agent, mode),
            };
            assert_eq!(
                approval_mode(&sender, ScriptTurnProfile::Interactive).unwrap(),
                expected
            );
            let unattended = approval_mode(&sender, ScriptTurnProfile::Unattended);
            if expected == ScriptApprovalMode::Policy {
                assert_eq!(unattended.unwrap(), expected);
            } else {
                assert!(matches!(
                    unattended,
                    Err(ScriptPolicyError::PermissionDenied(Some(
                        DenialCause::TurnProfile
                    )))
                ));
            }
        }
    }
}
