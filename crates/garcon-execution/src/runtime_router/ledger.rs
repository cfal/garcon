use std::rc::Rc;

#[cfg(any(test, feature = "test-support"))]
use futures::future::FutureExt;
use futures::future::LocalBoxFuture;
#[cfg(any(test, feature = "test-support"))]
use garcon_contract::chat_command_contracts::PermissionDecisionPayload;
use garcon_contract::chat_transient_feed::ChatTransientControlAction;
use garcon_interface::producer::AgentRunFailureDetail;
#[cfg(any(test, feature = "test-support"))]
use garcon_interface::resources::AgentPermissionResponseRef;
#[cfg(any(test, feature = "test-support"))]
use garcon_ledger::service::PermissionResolutionClaim;
use garcon_ledger::{producer_lease::ProducerLease, service::TranscriptLedgerService};

use crate::{
    chat_owner::{
        ChatSupervisor, OwnerStop, ProducerFailureSource, ProducerHook, ProducerHookKind,
        StopPosition,
    },
    types::ExecutionOperationResult,
};

use super::{RouterPermissionClaim, RuntimeRouterLedger};

#[cfg(any(test, feature = "test-support"))]
pub struct RuntimeTranscriptLedger(pub Rc<TranscriptLedgerService>);

pub struct OwnerRuntimeLedger {
    ledger: Rc<TranscriptLedgerService>,
    owners: Rc<ChatSupervisor>,
}

impl OwnerRuntimeLedger {
    pub fn new(ledger: Rc<TranscriptLedgerService>, owners: Rc<ChatSupervisor>) -> Self {
        Self { ledger, owners }
    }
}

impl RuntimeRouterLedger for OwnerRuntimeLedger {
    fn chat_supervisor(&self) -> Option<Rc<ChatSupervisor>> {
        Some(self.owners.clone())
    }
    fn active_chat_ids(&self) -> Vec<String> {
        self.ledger.active_chat_ids()
    }

    fn is_run_active(&self, chat_id: &str) -> bool {
        self.ledger.is_run_active(chat_id, None)
    }

    fn active_run_id(&self, chat_id: &str) -> Option<String> {
        self.ledger.active_run_id(chat_id)
    }

    fn open_producer(
        &self,
        chat_id: &str,
        agent_id: &str,
    ) -> ExecutionOperationResult<Rc<ProducerLease>> {
        self.owners.open_producer(chat_id, agent_id)
    }

    fn publish_producer_gap(
        &self,
        chat_id: &str,
        lease: &ProducerLease,
    ) -> ExecutionOperationResult<()> {
        self.owners.publish_producer_gap(chat_id, lease)
    }

    fn begin_run(&self, chat_id: &str, turn_id: &str) -> ExecutionOperationResult<String> {
        self.owners.begin_producer_run(chat_id, turn_id)
    }

    fn publish_run_hook(
        &self,
        chat: &str,
        lease: &ProducerLease,
        run: &str,
        kind: ProducerHookKind,
        callback: ProducerHook,
    ) -> ExecutionOperationResult<()> {
        self.owners
            .publish_run_hook(chat, lease, run, kind, callback)
    }

    fn interrupt_run(
        &self,
        chat_id: &str,
        marker: StopPosition,
    ) -> LocalBoxFuture<'static, ExecutionOperationResult<OwnerStop>> {
        self.owners.stop_producer_run(chat_id, marker)
    }

    fn fail_run(
        &self,
        chat_id: &str,
        run_id: &str,
        source: ProducerFailureSource,
        error: AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        self.owners
            .fail_producer_run(chat_id, run_id, source, error)
    }

    fn fail_producer_binding(
        &self,
        chat: &str,
        lease: &ProducerLease,
        failure: Option<(String, AgentRunFailureDetail)>,
    ) -> ExecutionOperationResult<()> {
        self.owners
            .fail_producer_binding(chat, lease, failure, None)
    }

    fn claim_permission_resolution(
        &self,
        control: &ChatTransientControlAction,
    ) -> ExecutionOperationResult<Box<dyn RouterPermissionClaim>> {
        self.owners.claim_permission(control)
    }

    fn take_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: &str,
    ) -> ExecutionOperationResult<()> {
        self.ledger
            .take_prepared_input(chat_id, Some(client_message_id));
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
struct PermissionClaim {
    ledger: Rc<TranscriptLedgerService>,
    claim: Rc<PermissionResolutionClaim>,
}

#[cfg(any(test, feature = "test-support"))]
impl RouterPermissionClaim for PermissionClaim {
    fn response(&self) -> &AgentPermissionResponseRef {
        &self.claim.decision.response
    }

    fn abandon(self: Box<Self>) -> ExecutionOperationResult<()> {
        self.ledger.abandon_permission_resolution(&self.claim)
    }

    fn retire(self: Box<Self>) -> ExecutionOperationResult<()> {
        self.ledger.retire_permission_resolution(&self.claim);
        Ok(())
    }

    fn complete(
        self: Box<Self>,
        decision: PermissionDecisionPayload,
    ) -> ExecutionOperationResult<()> {
        self.ledger
            .complete_permission_resolution(&self.claim, decision)?;
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RuntimeRouterLedger for RuntimeTranscriptLedger {
    fn active_chat_ids(&self) -> Vec<String> {
        self.0.active_chat_ids()
    }

    fn is_run_active(&self, chat_id: &str) -> bool {
        self.0.is_run_active(chat_id, None)
    }

    fn active_run_id(&self, chat_id: &str) -> Option<String> {
        self.0.active_run_id(chat_id)
    }

    fn open_producer(
        &self,
        chat_id: &str,
        agent_id: &str,
    ) -> ExecutionOperationResult<Rc<ProducerLease>> {
        self.0.open_producer(chat_id, agent_id)
    }

    fn publish_producer_gap(
        &self,
        chat_id: &str,
        _: &ProducerLease,
    ) -> ExecutionOperationResult<()> {
        self.0.publish_producer_gap_for_test(chat_id)
    }

    fn begin_run(&self, chat_id: &str, turn_id: &str) -> ExecutionOperationResult<String> {
        self.0.begin_run(chat_id, Some(turn_id))
    }

    fn publish_run_hook(
        &self,
        chat: &str,
        _: &ProducerLease,
        run: &str,
        _: ProducerHookKind,
        callback: ProducerHook,
    ) -> ExecutionOperationResult<()> {
        callback(self.0.is_run_active(chat, Some(run)))
    }

    fn interrupt_run(
        &self,
        chat_id: &str,
        marker: StopPosition,
    ) -> LocalBoxFuture<'static, ExecutionOperationResult<OwnerStop>> {
        let run_id = self.0.active_run_id(chat_id);
        let result = self.0.interrupt_run(chat_id);
        let interrupted = result.as_ref().is_ok_and(Option::is_some);
        let run_id = run_id.filter(|_| interrupted);
        let abort = marker.at_registered(interrupted, run_id.as_deref());
        let result = result.map(|_| OwnerStop::new(interrupted, run_id).with_abort(abort));
        futures::future::ready(result).boxed_local()
    }

    fn fail_run(
        &self,
        chat_id: &str,
        run_id: &str,
        _: ProducerFailureSource,
        error: AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        self.0.fail_run(chat_id, run_id, Some(error))?;
        Ok(())
    }

    fn fail_producer_binding(
        &self,
        chat: &str,
        lease: &ProducerLease,
        failure: Option<(String, AgentRunFailureDetail)>,
    ) -> ExecutionOperationResult<()> {
        let settled = failure.map_or(Ok(()), |(run, error)| {
            self.0.fail_run(chat, &run, Some(error)).map(|_| ())
        });
        settled.and(lease.close())
    }

    fn claim_permission_resolution(
        &self,
        control: &ChatTransientControlAction,
    ) -> ExecutionOperationResult<Box<dyn RouterPermissionClaim>> {
        let claim = self.0.claim_permission_resolution(control)?;
        Ok(Box::new(PermissionClaim {
            ledger: self.0.clone(),
            claim,
        }))
    }

    fn take_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: &str,
    ) -> ExecutionOperationResult<()> {
        self.0.take_prepared_input(chat_id, Some(client_message_id));
        Ok(())
    }
}
