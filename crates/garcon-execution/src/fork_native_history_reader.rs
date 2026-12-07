//! Reads the new native session's history from the instance that forked it.

use garcon_chats::{
    carryover::segments::carry_over_revision, registry_contracts::ChatRegistryEntry,
};
use garcon_interface::{
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream},
    resources::{AgentInstanceCallOptions, AgentResourceScope, assert_agent_resource_scope},
};
use garcon_js::{Clock, clock::to_iso_string};
use garcon_ledger::{
    contracts::LedgerRowDraft,
    native_history_seed::{NativeHistorySeedInput, import_native_history_drafts},
    preamble_history::PreambleHistoryEvidence,
    store::TranscriptReadSignal,
};

use crate::{
    integration_chat_reference::to_agent_chat_reference, session_types::NativeForkCleanup,
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

pub struct ForkNativeHistoryInput<'a> {
    pub target_chat_id: &'a str,
    pub source_session: &'a ChatRegistryEntry,
    pub fork: &'a NativeForkCleanup,
    pub signal: TranscriptReadSignal<'a>,
    pub preamble_evidence: &'a [PreambleHistoryEvidence],
}

pub async fn read_forked_native_history(
    directory: &AgentDirectory,
    clock: &dyn Clock,
    input: ForkNativeHistoryInput<'_>,
) -> ExecutionOperationResult<Option<Vec<LedgerRowDraft>>> {
    let expected = &input.fork.scope;
    let integration = directory.require(&expected.integration_id, Some(&expected.executor_id))?;
    assert_agent_resource_scope(&integration.producers.scope()?, expected)
        .map_err(|error| *error)?;
    let Some(history) = &integration.native_history_import else {
        return Ok(None);
    };
    let mut entry = input.source_session.clone();
    let session = &input.fork.session;
    entry.agent_session_id = Some(session.agent_session_id.clone());
    entry.native_session = session.native_session.clone();
    entry.native_seed_receipt = session.native_seed_receipt.clone();
    let chat = to_agent_chat_reference(
        &integration.descriptor.id,
        integration.settings.as_ref(),
        input.target_chat_id,
        &entry,
        &carry_over_revision(&[], None),
    )?;
    let importer = ScopedNativeHistory {
        history: history.as_ref(),
        expected,
    };
    import_native_history_drafts(NativeHistorySeedInput {
        chat,
        importer: &importer,
        signal: input.signal,
        now: &|| Ok(to_iso_string(clock.now_ms())?),
        preamble_evidence: input.preamble_evidence,
        on_rows_read: None,
    })
    .await
    .map(Some)
}

struct ScopedNativeHistory<'a> {
    history: &'a dyn AgentHistoryImport,
    expected: &'a AgentResourceScope,
}

impl AgentHistoryImport for ScopedNativeHistory<'_> {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        self.history.load(
            request,
            Some(AgentInstanceCallOptions {
                expected_scope: self.expected.clone(),
            }),
        )
    }
}
