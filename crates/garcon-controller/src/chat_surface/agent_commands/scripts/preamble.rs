use garcon_contract::{
    chat_search::TranscriptSearchPhase,
    script::preamble::render_script_preamble,
    script_permissions::{EffectiveScriptPolicy, ScriptTurnProfile, resolve_script_policy},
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
        if chat.script_permissions.is_off()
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
    use TranscriptSearchPhase as Search;
    render_script_preamble(
        policy,
        profile,
        garcon_contract::script::preamble::ScriptAvailability {
            transcript_search: matches!(
                availability.search,
                Some(Search::Ready | Search::Rebuilding | Search::Degraded)
            ),
            tickets: availability.tickets,
        },
    )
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
            let limits = if allowed {
                ScriptPermissions::EXECUTOR
            } else {
                ScriptPermissions::from_values(|key| match key {
                    Key::ReadChats | Key::ManageChats | Key::Schedules | Key::ForkChat => {
                        Value::Deny
                    }
                    _ => Value::Allow,
                })
            };
            let effective = resolve_script_policy(
                &ExecutorScriptRules::default(),
                &limits.intersect(permissions),
                ScriptTurnProfile::Interactive,
            );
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
            "return start_child_chat",
            "return resume_child_chat",
            "return stop_child_chat",
            "return archive_child_chat",
            "return delete_child_chat",
            "return watch_child_turns",
            "return get_child_turn",
            "return add_chat_row",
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
            "return rename_chat(",
            "return set_chat_tags(",
            "return update_schedule(",
            "return export_chat(",
            "return export_handoff(",
            "return fork_chat(",
            "return list_chats",
            "return find_chat(",
            "return search_transcripts",
            "return read_chat",
        ] {
            assert!(all.contains(marker), "missing {marker}");
            assert!(!no_reads.contains(marker), "leaked {marker}");
        }
        for name in [
            "list_agents",
            "list_models",
            "list_preambles",
            "list_schedules",
        ] {
            assert!(no_reads.contains(&format!("return {name}(")));
        }
        assert!(!no_reads.contains("return create_schedule("));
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
            &serde_json::from_value(serde_json::json!({"rules":{"read_tickets":"allow"}})).unwrap(),
            available(),
        )
        .unwrap();
        assert!(read_only_tickets.contains("return tickets.list"));
        assert!(!read_only_tickets.contains("return tickets.create"));
        assert!(render(true, &ScriptPermissions::OFF, available()).is_none());
    }
}
