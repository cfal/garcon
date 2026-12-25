use std::rc::Rc;

use garcon_contract::garcon_command_rejection::{
    GarconCommandIssue, GarconCommandRejection, garcon_command_rejection_content,
    garcon_command_rejection_guidance,
};
use garcon_js::to_iso_string;

use crate::agent_command_replies::{
    AgentCommandReplies, AgentCommandReplyContext, GarconCommandRejectionSource, ReplySource,
    ServerControlInput,
};

pub struct AgentCommandRejections {
    replies: AgentCommandReplies,
    context: AgentCommandReplyContext,
    accepts: Rc<dyn Fn(&str) -> bool>,
}

impl AgentCommandRejections {
    pub fn new(context: AgentCommandReplyContext, accepts: Rc<dyn Fn(&str) -> bool>) -> Self {
        Self {
            replies: AgentCommandReplies::new(context.clone()),
            context,
            accepts,
        }
    }

    pub fn reject(
        &self,
        source: GarconCommandRejectionSource,
        candidates: Vec<GarconCommandIssue>,
    ) {
        let address = ReplySource::Rejection(source.clone());
        let (replies, context, accepts) = (
            self.replies.clone(),
            self.context.clone(),
            self.accepts.clone(),
        );
        self.replies
            .launch(address.clone(), move |signal| async move {
                if !replies.current(&address, &signal)? {
                    return Ok(());
                }
                let issues: Vec<_> = candidates
                    .into_iter()
                    .filter(|issue| accepts(issue.command.as_str()))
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
                        inter_agent_message: None,
                    };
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
