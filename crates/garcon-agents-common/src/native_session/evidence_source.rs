use async_trait::async_trait;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::native_history::{AgentHistoryImportRequest, AgentNativeSessionAccess};
use garcon_interface::native_message_source::NativeSourced;
use garcon_interface::resources::ExecutorResult;

pub type AgentNativeEvidenceRequest = AgentHistoryImportRequest;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentNativeEvidenceSnapshot {
    pub messages: Vec<NativeSourced<ChatMessage>>,
}

#[async_trait(?Send)]
pub trait AgentNativeEvidenceSource: AgentNativeSessionAccess {
    async fn load(
        &self,
        request: AgentNativeEvidenceRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot>;
}
