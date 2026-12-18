use garcon_contract::{
    chat_search::TranscriptSearchPhase,
    script::preamble::render_script_preamble,
    script_permissions::{
        EffectiveScriptPolicy, ScriptPermissionKey, ScriptTurnProfile, resolve_script_policy,
    },
};

use super::{ChatScripts, ScriptInvocationKind};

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
        let workspace = scope.policy(ScriptInvocationKind::Python)?;
        let (limits, _) = crate::script_permissions::executor_policy(
            &scope.executors,
            &workspace,
            &chat.executor_id,
        )?;
        let features = scope.settings.feature_settings();
        Some(
            render_interactive(
                &resolve_script_policy(
                    true,
                    &workspace.script_defaults,
                    &chat.script_permissions,
                    limits,
                    profile,
                ),
                profile,
                Availability {
                    search: features
                        .transcript_search
                        .enabled
                        .then(|| operations.search.status().phase),
                    tickets: operations.tickets.service().is_ok(),
                    ticket_writes: features.agent_commands.tickets,
                },
            )
            .unwrap_or_default(),
        )
    }
}

struct Availability {
    search: Option<TranscriptSearchPhase>,
    tickets: bool,
    ticket_writes: bool,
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
            Key::ReadTickets => availability.tickets,
            Key::WriteTickets => availability.tickets && availability.ticket_writes,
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
        ExecutorScriptLimits, ScriptDefaults, ScriptPermissionKey as Key,
        ScriptPermissionValue as Value, ScriptPermissions,
    };

    use super::*;

    #[test]
    fn interactive_guidance_intersects_current_limits_permissions_and_available_services() {
        let defaults = ScriptDefaults::try_from(std::collections::BTreeMap::from([
            (Key::AddRow, Value::Ask),
            (Key::AddRowOther, Value::Ask),
            (Key::ChatStatus, Value::Ask),
            (Key::DiscoverAgents, Value::Ask),
            (Key::ManageChats, Value::Ask),
            (Key::ReadSchedules, Value::Ask),
            (Key::ManageSchedules, Value::Ask),
            (Key::ExportChat, Value::Ask),
            (Key::ForkChat, Value::Ask),
            (Key::ListChats, Value::Ask),
            (Key::ReadChat, Value::Ask),
            (Key::ReadChatDetails, Value::Ask),
            (Key::SearchTranscripts, Value::Ask),
        ]))
        .unwrap();
        let render = |allowed, permissions: &ScriptPermissions, availability| {
            let effective = resolve_script_policy(
                true,
                &defaults,
                permissions,
                ExecutorScriptLimits {
                    allow_workspace_reads: allowed,
                },
                ScriptTurnProfile::Interactive,
            );
            render_interactive(&effective, ScriptTurnProfile::Interactive, availability)
        };
        let available = || Availability {
            search: Some(TranscriptSearchPhase::Ready),
            tickets: true,
            ticket_writes: true,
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
            "return create_schedule(",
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
        assert!(no_reads.contains("return add_row("));
        assert!(no_reads.contains("return list_children"));
        let missing = render(
            true,
            &ScriptPermissions::default(),
            Availability {
                search: Some(TranscriptSearchPhase::Failed),
                tickets: false,
                ticket_writes: true,
            },
        )
        .unwrap();
        assert!(missing.contains("return read_chat"));
        assert!(!missing.contains("return search_transcripts"));
        assert!(!missing.contains("return tickets."));
        let read_only_tickets = render(
            true,
            &ScriptPermissions::default(),
            Availability {
                ticket_writes: false,
                ..available()
            },
        )
        .unwrap();
        assert!(read_only_tickets.contains("return tickets.list"));
        assert!(!read_only_tickets.contains("return tickets.create"));
        assert!(render(true, &ScriptPermissions::OFF, available()).is_none());
    }
}
