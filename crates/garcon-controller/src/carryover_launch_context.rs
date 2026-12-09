//! Binds fresh-start carryover to this workspace's ledger and fitting queue.

use std::{collections::HashSet, rc::Rc};

use async_trait::async_trait;
use garcon_chats::{
    carryover::{
        compaction::{
            CARRYOVER_COMPACTION_STARTED_NOTICE, CarryOverCompaction, CarryOverCompactionAgents,
            CarryOverCompactionDeps, CarryOverCompactionService,
        },
        context::{CreateCarriedContextInput, create_carried_context},
        outcome::{CarryOverNotice, CarryOverOutcome},
        prepared_store::PreparedCarryoverStore,
    },
    native_activity::OperationalNotice,
    token_fitting::client::TokenFittingWorker,
};
use garcon_contract::{
    settings::normalize_agent_switch_compaction_ui_settings,
    ws_events::{ChatOperationalNoticeDetail, ChatOperationalNoticeType},
};
use garcon_execution::{runtime_router::LaunchContext, types::ExecutionOperationResult};
use garcon_ledger::{
    contracts::TranscriptViewId,
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    store::TranscriptReadSignal,
};
use garcon_stores::settings::SettingsStore;

pub struct CarryoverLaunchContext {
    ledger: Rc<TranscriptLedgerService>,
    prepared: Rc<PreparedCarryoverStore>,
    compaction: Rc<CarryOverCompactionService>,
}

impl CarryoverLaunchContext {
    pub fn new(
        ledger: Rc<TranscriptLedgerService>,
        settings: Rc<SettingsStore>,
        prepared: Rc<PreparedCarryoverStore>,
        fitting: Rc<TokenFittingWorker>,
        agents: Rc<dyn CarryOverCompactionAgents>,
        notify: Rc<OperationalNotice>,
    ) -> Self {
        let compaction = CarryOverCompactionService::new(CarryOverCompactionDeps {
            agents,
            fitting,
            get_compaction_settings: Rc::new(move || {
                Ok(normalize_agent_switch_compaction_ui_settings(
                    &settings.ui_settings()["agentSwitchCompaction"],
                ))
            }),
            on_compaction_started: Some(Rc::new(move |chat| {
                notify(
                    chat,
                    ChatOperationalNoticeType::Info,
                    CARRYOVER_COMPACTION_STARTED_NOTICE,
                    ChatOperationalNoticeDetail::CarryoverCompactionStarted,
                )
            })),
        });
        Self {
            ledger,
            prepared,
            compaction: Rc::new(compaction),
        }
    }

    pub(crate) fn compaction(&self) -> Rc<dyn CarryOverCompaction> {
        self.compaction.clone()
    }
}

#[async_trait(?Send)]
impl LaunchContext for CarryoverLaunchContext {
    async fn create_carried_context(
        &self,
        input: CreateCarriedContextInput<'_>,
        excluded_ordinals: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        let chat = input.chat_id;
        let signal = input.signal.map(TranscriptReadSignal::new);
        create_carried_context(
            input,
            || async {
                let excluded: HashSet<_> = excluded_ordinals.iter().copied().collect();
                self.ledger
                    .carryover_messages(chat, &excluded, signal)
                    .await
            },
            &self.prepared,
            Some(self.compaction.as_ref()),
        )
        .await
    }

    async fn append_carryover_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        self.ledger
            .append_carryover_notice(
                chat,
                view,
                TranscriptNoticeInput {
                    title: Some(notice.title),
                    content: &notice.content,
                    detail: notice.detail.as_ref(),
                    at: None,
                },
            )
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use garcon_chats::carryover::compaction::CompactionSelection;
    use garcon_contract::{
        chat_types::{AssistantMessage, ChatMessage},
        settings::GenerationSelectionUiSettings,
    };
    use garcon_ledger::{
        contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
        store::{InitializeViewInput, TranscriptLedgerStore},
    };
    use tokio::task::LocalSet;
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct UnusedGeneration;

    #[async_trait(?Send)]
    impl CarryOverCompactionAgents for UnusedGeneration {
        async fn resolve_compaction_selection(
            &self,
            _: &GenerationSelectionUiSettings,
            _: Option<&CancellationToken>,
        ) -> ExecutionOperationResult<Option<CompactionSelection>> {
            panic!("small histories must not resolve a compaction model");
        }

        fn single_query_runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
            panic!("small histories must not resolve a compaction model");
        }

        async fn run_single_query_with_session_loss_retry(
            &self,
            _: &str,
            _: &CompactionSelection,
            _: u64,
            _: Option<&CancellationToken>,
        ) -> ExecutionOperationResult<String> {
            panic!("small histories must not run a compaction query");
        }
    }

    #[tokio::test]
    async fn plans_from_the_ledger_without_resending_prepared_prompt_rows() {
        LocalSet::new().run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let root = workspace.path().to_str().unwrap();
            let store = Rc::new(TranscriptLedgerStore::new_managed(root, Default::default()).unwrap());
            let ledger = Rc::new(TranscriptLedgerService::new(store.clone(), Default::default()));
            let settings = SettingsStore::open(root, Default::default()).await.unwrap();
            let view = transcript_view_id("fixture-view").unwrap();
            let draft = |content: &str| LedgerRowDraft {
                at: "2026-01-01T00:00:00.000Z".into(), provider_meta: None,
                data: LedgerRowData::ProviderRow { message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: "2026-01-01T00:00:00.000Z".into(), content: content.into(), questions: None,
                }) },
            };
            store.seed_view_for_test("fixture", InitializeViewInput {
                view_id: Some(view.clone()), content_start_ordinal: 1,
                rows: &[draft("keep this"), draft("do not resend this")],
            }).await.unwrap();
            let _pin = store.pin_chat_for_test("fixture").await.unwrap();
            let launch = CarryoverLaunchContext::new(ledger, settings, Rc::default(), Rc::default(), Rc::new(UnusedGeneration), Rc::new(|_, _, _, _| Ok(())));
            let outcome = launch.create_carried_context(CreateCarriedContextInput {
                on_compaction_started: None, chat_id: "fixture", agent_id: "codex", executor_id: None,
                ownership_epoch: Some("fixture"), model: Some("fixture"), transcript_view_id: view.as_str(),
                destination_prompt: "Continue", client_request_id: None, signal: None,
            }, &[2]).await.unwrap();
            let resolved = garcon_chats::carryover::outcome::resolve_carry_over_outcome(outcome);
            let context = resolved.context.unwrap();
            assert!(context.prefix.contains("keep this"));
            assert!(!context.prefix.contains("do not resend this"));
            launch.append_carryover_notice("fixture", &view, resolved.notice.unwrap()).await.unwrap();
            assert!(matches!(&store.current_rows("fixture").unwrap()[2].data, LedgerRowData::Notice { message, .. } if message == "Earlier chat history was small enough to carry over as context."));
        }).await;
    }
}
