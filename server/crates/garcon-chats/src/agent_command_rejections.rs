//! Ports `server/legacy/server/controller/chats/agent-command-rejections.ts`.

use std::rc::Rc;

use garcon_contract::{
    garcon_command_rejection::{
        GarconCommandIssue, GarconCommandRejection, garcon_command_rejection_content,
        garcon_command_rejection_guidance,
    },
    settings::AgentCommandsFeatureSettings,
};
use garcon_js::to_iso_string;

use crate::agent_command_replies::{
    AgentCommandReplies, AgentCommandReplyContext, GarconCommandRejectionSource, ReplySource,
    ServerControlInput,
};

pub struct AgentCommandRejections {
    replies: AgentCommandReplies,
    context: AgentCommandReplyContext,
    settings: Rc<dyn Fn() -> AgentCommandsFeatureSettings>,
}

impl AgentCommandRejections {
    pub fn new(
        context: AgentCommandReplyContext,
        settings: Rc<dyn Fn() -> AgentCommandsFeatureSettings>,
    ) -> Self {
        Self {
            replies: AgentCommandReplies::new(context.clone()),
            context,
            settings,
        }
    }

    pub fn reject(
        &self,
        source: GarconCommandRejectionSource,
        candidates: Vec<GarconCommandIssue>,
    ) {
        let address = ReplySource::Rejection(source.clone());
        let (replies, context, settings) = (
            self.replies.clone(),
            self.context.clone(),
            self.settings.clone(),
        );
        self.replies
            .launch(address.clone(), move |signal| async move {
                if !replies.current(&address, &signal)? {
                    return Ok(());
                }
                let settings = settings();
                let issues: Vec<_> = candidates
                    .into_iter()
                    .filter(|issue| command_enabled(&settings, issue.command.as_str()))
                    .collect();
                if issues.is_empty() {
                    return Ok(());
                }
                let result = async {
                    let rejection = GarconCommandRejection {
                        source_view_id: source.view_id.as_str().to_owned(),
                        source_ordinal: source.notice_ordinal,
                        message: garcon_command_rejection_guidance(
                            issues.iter().map(|issue| issue.command.as_str()),
                        ),
                        issues,
                    };
                    let input = ServerControlInput {
                        content: garcon_command_rejection_content(&serde_json::to_value(
                            rejection,
                        )?),
                        transcript_view_id: source.view_id,
                        created_at: to_iso_string(context.clock.now_ms())?,
                        receipt: None,
                    };
                    // A late steer may be acknowledged without being sampled before the turn ends.
                    context
                        .execution
                        .queue_server_control_input(&source.chat_id, input, &signal)
                        .await
                }
                .await;
                if let Err(error) = result
                    && !signal.is_cancelled()
                {
                    replies.report(&address, "result-delivery", error.as_ref(), None);
                }
                Ok(())
            });
    }

    pub fn discard_source(&self, chat_id: &str) {
        self.replies.discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.replies.shutdown();
    }
}

fn command_enabled(settings: &AgentCommandsFeatureSettings, command: &str) -> bool {
    settings.enabled
        && match command {
            "start-agent" => settings.start_agent,
            "resume-agent" | "stop-agent" => settings.resume_agent,
            "send-message" => settings.send_message,
            "schedule" => settings.schedule,
            _ => command.starts_with("ticket-") && settings.tickets,
        }
}
