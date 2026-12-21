use garcon_contract::{
    chat_search::TranscriptSearchPhase,
    script::preamble::render_script_preamble,
    script_permissions::{
        EffectiveScriptPolicy, ScriptPermissionKey, ScriptTurnProfile, resolve_script_policy,
    },
};

use super::ChatScripts;

impl ChatScripts {
    pub(in crate::chat_surface::agent_commands) fn preamble(
        &self,
        chat_id: &str,
        profile: ScriptTurnProfile,
    ) -> Option<String> {
        let operations = &self.ports.operations;
        let scope = &operations.scope;
        let chat = scope.chats.script_policy(chat_id)?;
        if chat.script_permissions.mode()
            == garcon_contract::script_permissions::ScriptPermissionMode::Off
            || profile == ScriptTurnProfile::EmitOnly
            || scope.ownership.has_pending(chat_id)
            || !scope.executors.is_script_ready(&chat.executor_id)
        {
            return None;
        }
        let workspace = scope.policy()?;
        let (limits, _) = crate::script_permissions::executor_policy(
            &scope.executors,
            &workspace,
            &chat.executor_id,
        )?;
        let features = scope.settings.feature_settings();
        Some(
            render_interactive(
                &resolve_script_policy(&limits, &chat.script_permissions, profile),
                profile,
                Availability {
                    search: features
                        .transcript_search
                        .enabled
                        .then(|| operations.search.status().phase),
                    tickets: operations.tickets.service().is_ok(),
                },
            )
            .unwrap_or_default(),
        )
    }
}

struct Availability {
    search: Option<TranscriptSearchPhase>,
    tickets: bool,
}

fn render_interactive(
    policy: &EffectiveScriptPolicy,
    profile: ScriptTurnProfile,
    availability: Availability,
) -> Option<String> {
    use ScriptPermissionKey as Key;
    use TranscriptSearchPhase as Search;

    let supported = Key::ALL
        .into_iter()
        .filter(|key| match key {
            Key::SearchTranscripts => matches!(
                availability.search,
                Some(Search::Ready | Search::Rebuilding | Search::Degraded)
            ),
            Key::ReadTickets | Key::WriteTickets => availability.tickets,
            Key::ChatId
            | Key::Persist
            | Key::ListChildren
            | Key::StartChat
            | Key::ResumeChat
            | Key::WatchTurns
            | Key::ReplyParent
            | Key::RetireChild
            | Key::StopChat
            | Key::CopyHistory
            | Key::ChangeTarget
            | Key::DeleteChat
            | Key::SendMessage
            | Key::Schedule
            | Key::ListChats
            | Key::ReadChat
            | Key::ReadChatDetails
            | Key::AddRow
            | Key::AddRowOther
            | Key::ChatStatus
            | Key::DiscoverAgents
            | Key::ManageChats
            | Key::ReadSchedules
            | Key::ManageSchedules
            | Key::ExportChat
            | Key::ForkChat => true,
        })
        .collect::<Vec<_>>();
    render_script_preamble(policy, profile, &supported)
}

#[cfg(test)]
mod tests {
    use garcon_contract::script_permissions::{
        ExecutorScriptRules, ScriptPermissionKey as Key, ScriptPermissionValue as Value,
        ScriptPermissions,
    };

    use super::*;

    #[test]
    fn interactive_guidance_intersects_current_limits_permissions_and_available_services() {
        let render = |allowed: bool, permissions: &ScriptPermissions, availability| {
            let mut rules = ExecutorScriptRules::preset(|_| Value::Allow);
            if !allowed {
                for key in [
                    Key::ChatStatus,
                    Key::DiscoverAgents,
                    Key::ManageChats,
                    Key::ReadSchedules,
                    Key::ManageSchedules,
                    Key::ExportChat,
                    Key::ForkChat,
                    Key::ListChats,
                    Key::ReadChat,
                    Key::ReadChatDetails,
                    Key::SearchTranscripts,
                ] {
                    rules.rules.insert(key, Value::Deny);
                }
            }
            let effective =
                resolve_script_policy(&rules, permissions, ScriptTurnProfile::Interactive);
            render_interactive(&effective, ScriptTurnProfile::Interactive, availability)
        };
        let available = || Availability {
            search: Some(TranscriptSearchPhase::Ready),
            tickets: true,
        };
        let all = render(true, &ScriptPermissions::default(), available()).unwrap();
        for marker in [
            "return add_row(",
            "return chat_id()",
            "persist['checked']",
            "return send_message",
            "return list_children",
            "return start_chat",
            "return resume_chat",
            "return stop_chat",
            "return delete_chat",
            "copy_history=True",
            "return tickets.edit_comment(",
            "return tickets.delete_comment(",
            "return tickets.list",
            "return tickets.create",
            "return create_schedule(",
        ] {
            assert!(all.contains(marker), "missing {marker}");
        }
        let no_reads = render(false, &ScriptPermissions::default(), available()).unwrap();
        for marker in [
            "return chat_status(",
            "return list_agents(",
            "return list_models(",
            "return rename_chat(",
            "return set_chat_tags(",
            "return list_schedules(",
            "return update_schedule(",
            "return export_chat(",
            "return export_handoff(",
            "return fork_chat(",
            "return list_chats",
            "return search_transcripts",
            "return read_chat",
        ] {
            assert!(all.contains(marker), "missing {marker}");
            assert!(!no_reads.contains(marker), "leaked {marker}");
        }
        assert!(no_reads.contains("return create_schedule("));
        assert!(no_reads.contains("return add_row("));
        assert!(no_reads.contains("return list_children"));
        let missing = render(
            true,
            &ScriptPermissions::default(),
            Availability {
                search: Some(TranscriptSearchPhase::Failed),
                tickets: false,
            },
        )
        .unwrap();
        assert!(missing.contains("return read_chat"));
        assert!(!missing.contains("return search_transcripts"));
        assert!(!missing.contains("return tickets."));
        let read_only_tickets = render(
            true,
            &serde_json::from_value(
                serde_json::json!({"mode":"custom","rules":{"write_tickets":"deny"}}),
            )
            .unwrap(),
            available(),
        )
        .unwrap();
        assert!(read_only_tickets.contains("return tickets.list"));
        assert!(!read_only_tickets.contains("return tickets.create"));
        assert!(render(true, &ScriptPermissions::OFF, available()).is_none());
    }
}
