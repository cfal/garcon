use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use futures::future::{FutureExt, LocalBoxFuture, Shared};
use garcon_base::{log::Logger, panic_containment::contain_sync};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload, chat_id::ChatId,
    chat_transient_feed::ChatTransientControlAction,
};
use garcon_interface::{
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent, AgentProducerEvent,
        AgentProducerNotificationEvent, AgentRunFailureDetail, RemoteProducerDisposition,
        RemoteProducerFrame, RemoteProducerOfferRefusal, RemoteProducerReceipt,
        RemoteProducerSettlement,
    },
    resources::{AgentPermissionResponseRef, ExecutorResult},
};
use garcon_ledger::{
    contracts::RunOutcome,
    errors::{LedgerError, TranscriptSinkClosedError},
    producer_lease::ProducerLease,
    service::{LedgerProducerTarget, PermissionResolutionClaim, ProducerSettlement},
};
use tokio::sync::oneshot;

use super::{
    ChatOwner, ChatSupervisor, RowRefusal, allocate_id, storage_failure,
    transition::{
        BindingEpoch, Control, Disposition, Effect, LinkGen, Reservation, Settlement, StopMarker,
        StopOffer, StopTarget, Ticket, TurnGen,
    },
};
use crate::{
    chat_execution_coordinator::shared_error,
    execution_attempt::QueueExecutionAttempt,
    execution_ownership::AdmissionAbortReason,
    producer_bindings::{RemoteRoute, TranscriptProducerLease},
    remote_client::{decode_remote_event, finished_launch},
    runtime_router::RouterPermissionClaim,
    types::contained_result,
};

pub(super) struct BoundProducer {
    pub(super) epoch: BindingEpoch,
    target: LedgerProducerTarget,
    pub(super) lease: Rc<ProducerLease>,
    remote_link: RefCell<Option<(String, LinkGen)>>,
    gap_reported: Cell<bool>,
}

pub(super) struct RemoteFrame {
    frame: RemoteProducerFrame<'static>,
    binding: Rc<BoundProducer>,
    receipt: RemoteProducerReceipt,
    route: RemoteRoute,
}

const _: () = assert!(
    crate::remote_producer_budget::FRAME_OVERHEAD
        >= 2 * super::transition::ready_entry_size::<super::OwnerPayloads>()
            + std::mem::size_of::<RemoteFrame>()
            + 192
);

pub(super) struct OwnerAttempt {
    pub(super) generation: TurnGen,
    run_id: String,
    preparing: Option<Weak<QueueExecutionAttempt>>,
    continuation: Option<Reservation>,
}

impl OwnerAttempt {
    fn matches(&self, run: &str) -> bool {
        self.preparing.as_ref().and_then(Weak::upgrade).map_or_else(
            || self.run_id == run,
            |attempt| attempt.identity().turn_id.as_deref() == Some(run),
        )
    }
}

pub(super) struct LocalFrame {
    binding: Rc<BoundProducer>,
    work: LocalProducerWork,
    result: Rc<RefCell<Option<ExecutorResult<()>>>>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "LocalFrame is already boxed in the owner queue; boxing the event would add a second allocation"
)]
enum LocalProducerWork {
    Event(AgentProducerEvent),
    Gap,
}

pub(super) enum ControlWork {
    Fail {
        binding: Option<Rc<BoundProducer>>,
        run_id: String,
        error: AgentRunFailureDetail,
        result: SyncResult,
    },
    LeaseClose(Rc<BoundProducer>),
    BindingFailure {
        binding: Rc<BoundProducer>,
        failure: Option<(String, AgentRunFailureDetail)>,
        abort: Option<StopAbort>,
        result: SyncResult,
    },
    RunHook(ProducerHook),
    TerminalReturn(SyncResult),
    Permission {
        claim: Rc<PermissionResolutionClaim>,
        decision: PermissionReturn,
        result: SyncResult,
    },
}

type SyncResult = Rc<RefCell<Option<ExecutorResult<()>>>>;

pub type ProducerHook = Box<dyn FnOnce(bool) -> ExecutorResult<()>>;

#[derive(Clone, Copy)]
pub enum ProducerHookKind {
    Started,
    Steerable,
    LaunchSettled,
}

#[derive(Clone, Copy)]
pub enum ProducerFailureSource {
    Run,
    LostLaunch,
}

type StopAbort = Box<dyn FnOnce()>;
type CaptureStopAbort = Box<dyn FnOnce(&str) -> Option<StopAbort>>;

pub struct StopPositioned {
    pub(crate) publish: Box<dyn FnOnce()>,
    pub(crate) cancel_admission: Option<Box<dyn FnOnce()>>,
}

impl StopPositioned {
    pub fn publication(publish: Box<dyn FnOnce()>) -> Self {
        Self {
            publish,
            cancel_admission: None,
        }
    }

    pub(crate) fn cancel_admission(self) -> bool {
        let Some(cancel) = self.cancel_admission else {
            return false;
        };
        cancel();
        true
    }
}

pub struct StopPosition {
    pub(crate) publish: StopPositioned,
    pub(crate) capture_abort: CaptureStopAbort,
}

impl StopPosition {
    #[cfg(test)]
    pub(super) fn only_publish(publish: Box<dyn FnOnce()>) -> Self {
        Self {
            publish: StopPositioned::publication(publish),
            capture_abort: Box::new(|_| None),
        }
    }

    pub(crate) fn at_registered(
        self,
        interrupted: bool,
        run_id: Option<&str>,
    ) -> Option<StopAbort> {
        let StopPositioned {
            publish,
            cancel_admission,
        } = self.publish;
        if interrupted && let Some(cancel) = cancel_admission {
            cancel();
        }
        let abort = run_id.and_then(self.capture_abort);
        let _ = contain_sync("chat_owner.stop_position", publish).map_err(|panic| {
            panic.log(
                &garcon_base::log::create_logger("chat-owner"),
                "Stop publication registration failed",
            );
        });
        abort
    }
}

#[derive(Clone)]
pub struct OwnerStop {
    pub interrupted: bool,
    pub run_id: Option<String>,
    abort: Option<Rc<RefCell<Option<StopAbort>>>>,
}

impl OwnerStop {
    pub(crate) fn new(interrupted: bool, run_id: Option<String>) -> Self {
        Self {
            interrupted,
            run_id,
            abort: None,
        }
    }

    pub(crate) fn with_abort(mut self, abort: Option<StopAbort>) -> Self {
        if let Some(abort) = abort {
            let intent = Rc::new(RefCell::new(Some(abort)));
            self.abort = Some(intent);
            let fallback = self.clone();
            // A dropped waiter cannot cancel the native effect of a committed Stop.
            tokio::task::spawn_local(async move { fallback.dispatch_abort() });
        }
        self
    }

    pub(crate) fn dispatch_abort(&self) {
        let intent = self.abort.as_ref().and_then(|abort| abort.take());
        if let Some(dispatch) = intent {
            dispatch();
        }
    }
}

pub(super) struct StopCompletion {
    marker: RefCell<Option<StopPosition>>,
    abort: RefCell<Option<StopAbort>>,
    reply: RefCell<Option<oneshot::Sender<ExecutorResult<OwnerStop>>>>,
    result: Shared<LocalBoxFuture<'static, Result<OwnerStop, AdmissionAbortReason>>>,
}

impl StopCompletion {
    fn new(marker: StopPosition) -> Self {
        let (reply, result) = oneshot::channel::<ExecutorResult<OwnerStop>>();
        let result = async move {
            let result = result
                .await
                .map_err(|error| Rc::new(Box::new(error) as Box<dyn std::error::Error>))?;
            result.map_err(Rc::new)
        }
        .boxed_local()
        .shared();
        Self {
            marker: RefCell::new(Some(marker)),
            abort: RefCell::new(None),
            reply: RefCell::new(Some(reply)),
            result,
        }
    }

    fn positioned(&self, interrupted: bool, stopped_run: Option<&str>) {
        if let Some(marker) = self.marker.take() {
            self.abort
                .replace(marker.at_registered(interrupted, stopped_run));
        }
    }
}

pub(super) enum PermissionReturn {
    Complete(PermissionDecisionPayload),
    Abandon,
    Retire,
}

impl PermissionReturn {
    fn on_stale(completing: bool) -> ExecutorResult<()> {
        if completing {
            return Err(LedgerError::PermissionNotActionable.into());
        }
        Ok(())
    }
}

enum TerminalRetirement {
    Inline,
    AfterFanout,
}

struct AppliedProducer {
    settlement: Settlement,
    result: ExecutorResult<()>,
}

impl AppliedProducer {
    fn provider_reply(self) -> ExecutorResult<()> {
        debug_assert!(self.result.is_err() || self.settlement.proves_body());
        self.result
    }
}

pub struct TerminalReturn {
    owner: ChatOwner,
    reservation: Option<Reservation>,
}

impl TerminalReturn {
    pub(crate) fn complete(mut self) -> ExecutorResult<()> {
        let Some(reservation) = self.reservation.take() else {
            return Ok(());
        };
        let result = Rc::new(RefCell::new(None));
        let offered = self
            .owner
            .slot
            .order
            .borrow_mut()
            .complete_return(reservation, ControlWork::TerminalReturn(result.clone()));
        if let Err(rejected) = offered {
            // This return retires owner state, not the terminal already registered in Q1.
            return match rejected.reason {
                super::Refusal::Stale | super::Refusal::Fenced | super::Refusal::Sealed => Ok(()),
                reason => Err(producer_refusal(reason)),
            };
        }
        self.owner.slot.wake.notify_one();
        self.owner.pump();
        let settled = result.take();
        settled.unwrap_or_else(|| Err("Terminal continuation did not settle".into()))
    }
}

impl Drop for TerminalReturn {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            self.owner
                .slot
                .order
                .borrow_mut()
                .release_reservation(reservation);
            self.owner.slot.wake.notify_one();
        }
    }
}

struct PermissionClaim {
    owner: ChatOwner,
    reservation: Option<Reservation>,
    claim: Rc<PermissionResolutionClaim>,
}

impl PermissionClaim {
    fn settle(&mut self, decision: PermissionReturn) -> ExecutorResult<()> {
        let completing = matches!(decision, PermissionReturn::Complete(_));
        let Some(reservation) = self.reservation.take() else {
            return PermissionReturn::on_stale(completing);
        };
        let result = Rc::new(RefCell::new(None));
        let offered = self.owner.slot.order.borrow_mut().complete_return(
            reservation,
            ControlWork::Permission {
                claim: self.claim.clone(),
                decision,
                result: result.clone(),
            },
        );
        if offered.is_err() {
            return PermissionReturn::on_stale(completing);
        }
        self.owner.slot.wake.notify_one();
        self.owner.pump();
        let settled = result.take();
        settled.unwrap_or_else(|| Err("Permission completion did not settle".into()))
    }
}

impl Drop for PermissionClaim {
    fn drop(&mut self) {
        if self.reservation.is_some() {
            let _ = self.settle(PermissionReturn::Retire);
        }
    }
}

impl RouterPermissionClaim for PermissionClaim {
    fn response(&self) -> &AgentPermissionResponseRef {
        &self.claim.decision.response
    }

    fn abandon(mut self: Box<Self>) -> ExecutorResult<()> {
        self.settle(PermissionReturn::Abandon)
    }

    fn retire(mut self: Box<Self>) -> ExecutorResult<()> {
        self.settle(PermissionReturn::Retire)
    }

    fn complete(mut self: Box<Self>, decision: PermissionDecisionPayload) -> ExecutorResult<()> {
        self.settle(PermissionReturn::Complete(decision))
    }
}

impl ChatSupervisor {
    #[cfg(feature = "test-support")]
    pub fn queued_stop_for_test(&self, chat: &ChatId) -> Option<super::QueuedStopObservation> {
        let slot = self.state.slots.borrow().get(chat).cloned()?;
        let order = slot.order.borrow();
        let marker = order.queued_stop_for_test()?;
        let attempt = slot.attempt.borrow();
        let target = attempt
            .as_ref()
            .filter(|attempt| Some(attempt.generation) == marker.target)?;
        Some(super::QueuedStopObservation {
            run_id: target.run_id.clone(),
            through: marker.through.0,
            marker: marker.ticket.seq.0,
            disposed: order.disposed().0,
            admission_closed: !order.attempt_admits(target.generation),
        })
    }

    #[cfg(feature = "test-support")]
    pub fn complete_terminal_for_test(&self, chat: &str, run: &str) -> ExecutorResult<()> {
        self.take_terminal_return(chat, run)
            .map_or(Ok(()), TerminalReturn::complete)
    }

    fn for_chat(&self, chat: &str) -> ExecutorResult<ChatOwner> {
        let chat = ChatId::parse_str(chat)?;
        let incarnation = self
            .state
            .capture_incarnation(&chat)
            .map_err(RowRefusal::error)?;
        self.state
            .owner(&chat, incarnation)
            .map_err(RowRefusal::error)
    }

    pub(crate) fn open_producer(
        &self,
        chat: &str,
        agent: &str,
    ) -> ExecutorResult<Rc<ProducerLease>> {
        if self.state.producer_ingress_sealed.get() {
            return Err(TranscriptSinkClosedError.into());
        }
        let owner = self.for_chat(chat)?;
        let target = self.state.writer.producer_target(chat, agent)?;
        let epoch = BindingEpoch(allocate_id(&self.state.next_binding_epoch));
        owner
            .slot
            .order
            .borrow_mut()
            .install_binding(owner.slot.identity.incarnation, epoch, LinkGen(0))
            .map_err(producer_refusal)?;
        let slot = Rc::downgrade(&owner.slot);
        let state = Rc::downgrade(&owner.supervisor);
        let publish_chat = owner.chat_id.clone();
        let close_chat = publish_chat.clone();
        let publish_slot = slot.clone();
        let publish_state = state.clone();
        let lease = ProducerLease::new(
            move |_lease, event| {
                let owner = ChatOwner {
                    chat_id: publish_chat.clone(),
                    slot: publish_slot.upgrade().ok_or(TranscriptSinkClosedError)?,
                    supervisor: publish_state.upgrade().ok_or(TranscriptSinkClosedError)?,
                };
                owner.publish(epoch, LocalProducerWork::Event(event))
            },
            move |lease| {
                if let (Some(slot), Some(supervisor)) = (slot.upgrade(), state.upgrade()) {
                    ChatOwner {
                        chat_id: close_chat,
                        slot,
                        supervisor,
                    }
                    .lease_closed(epoch, lease);
                }
                Ok(())
            },
        );
        let binding = Rc::new(BoundProducer {
            epoch,
            target,
            lease: lease.clone(),
            remote_link: RefCell::new(None),
            gap_reported: Cell::new(false),
        });
        self.state
            .writer
            .attach_producer(&binding.target, lease.clone());
        owner.slot.producer.replace(Some(binding));
        Ok(lease)
    }

    pub(crate) fn offer_remote(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
        route: impl FnOnce() -> RemoteRoute,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let closed = RemoteProducerOfferRefusal::Closed;
        if self.state.producer_ingress_sealed.get() || !receipt.can_settle() {
            return Err((closed, receipt));
        }
        let Ok(owner) = self.for_chat(chat) else {
            return Err((closed, receipt));
        };
        let Some(binding) = owner
            .slot
            .producer
            .borrow()
            .as_ref()
            .filter(|bound| {
                let current: Rc<dyn TranscriptProducerLease> = bound.lease.clone();
                Rc::ptr_eq(&current, lease)
            })
            .cloned()
        else {
            return Err((closed, receipt));
        };
        let incarnation = owner.slot.identity.incarnation;
        let mut order = owner.slot.order.borrow_mut();
        let mut remote_link = binding.remote_link.borrow_mut();
        let link = match remote_link.as_ref() {
            Some((connection, current)) if connection == &frame.connection_id => *current,
            previous => {
                let old = previous.map_or(LinkGen(0), |(_, generation)| *generation);
                let next = LinkGen(allocate_id(&self.state.next_link_gen));
                // RemoteProducers has already verified the authenticated backing.
                if !matches!(
                    order.replace_link(incarnation, binding.epoch, old, next),
                    Ok(true)
                ) {
                    return Err((closed, receipt));
                }
                *remote_link = Some((frame.connection_id.clone(), next));
                next
            }
        };
        let admitted =
            order.offer_remote_with(incarnation, binding.epoch, link, receipt, |receipt| {
                let Some(credit) = self
                    .state
                    .remote_budget
                    .reserve(incarnation, frame.wire_bytes)
                else {
                    return Err((super::Refusal::DataFull, receipt));
                };
                let frame = Box::new(RemoteFrame {
                    frame: frame.into_owned(),
                    binding: binding.clone(),
                    receipt,
                    route: route(),
                });
                Ok((credit, frame))
            });
        match admitted {
            Ok(_) => {
                owner.slot.wake.notify_one();
                Ok(())
            }
            Err((super::Refusal::DataFull, receipt)) => {
                Err((RemoteProducerOfferRefusal::Overloaded, receipt))
            }
            Err((_, receipt)) => Err((closed, receipt)),
        }
    }

    pub(crate) fn publish_producer_gap(
        &self,
        chat: &str,
        lease: &ProducerLease,
    ) -> ExecutorResult<()> {
        let owner = self.for_chat(chat)?;
        let epoch = owner
            .slot
            .producer
            .borrow()
            .as_ref()
            .filter(|binding| std::ptr::eq(binding.lease.as_ref(), lease))
            .map(|binding| binding.epoch)
            .ok_or(TranscriptSinkClosedError)?;
        owner.publish(epoch, LocalProducerWork::Gap)
    }

    pub(crate) fn publish_run_hook(
        &self,
        chat: &str,
        lease: &ProducerLease,
        run_id: &str,
        kind: ProducerHookKind,
        callback: ProducerHook,
    ) -> ExecutorResult<()> {
        let owner = self.for_chat(chat)?;
        if !owner
            .slot
            .producer
            .borrow()
            .as_ref()
            .is_some_and(|producer| std::ptr::eq(producer.lease.as_ref(), lease))
        {
            return callback(false);
        }
        let generation = owner
            .slot
            .attempt
            .borrow()
            .as_ref()
            .filter(|attempt| attempt.matches(run_id))
            .map(|attempt| attempt.generation);
        let Some(generation) = generation else {
            return callback(false);
        };
        let kind = match kind {
            ProducerHookKind::Started => Control::Started(generation),
            ProducerHookKind::Steerable => Control::Steerable(generation),
            ProducerHookKind::LaunchSettled => Control::LaunchSettled(generation),
        };
        let offered = owner.slot.order.borrow_mut().offer_run_control(
            owner.slot.identity.incarnation,
            kind,
            ControlWork::RunHook(callback),
        );
        match offered {
            Ok(_) => {
                owner.slot.wake.notify_one();
                owner.pump();
                Ok(())
            }
            Err(rejected) if rejected.reason == super::Refusal::AdmissionClosed => {
                let super::Command::Control {
                    command: ControlWork::RunHook(callback),
                    ..
                } = rejected.command
                else {
                    return Err("An unexpected command was returned for a refused run hook".into());
                };
                callback(false)
            }
            Err(rejected) => Err(producer_refusal(rejected.reason)),
        }
    }

    pub(crate) fn begin_producer_run(&self, chat: &str, run: &str) -> ExecutorResult<String> {
        if self.state.producer_ingress_sealed.get() {
            return Err(TranscriptSinkClosedError.into());
        }
        let owner = self.for_chat(chat)?;
        owner.pump();
        let incarnation = owner.slot.identity.incarnation;
        let known = owner
            .slot
            .attempt
            .borrow()
            .as_ref()
            .filter(|attempt| attempt.matches(run))
            .map(|attempt| attempt.generation);
        let generation = match known {
            Some(generation) => generation,
            None => owner.install_attempt(run, None)?,
        };
        if !owner.slot.order.borrow().attempt_admits(generation) {
            return Err(TranscriptSinkClosedError.into());
        }
        let result = self.state.writer.begin_producer_run(chat, run);
        if result.is_err() {
            owner.retire_attempt();
            return result;
        }
        owner
            .slot
            .order
            .borrow_mut()
            .begin_run(incarnation, generation)
            .map_err(producer_refusal)?;
        owner.slot.attempt.replace(Some(OwnerAttempt {
            generation,
            run_id: run.into(),
            preparing: None,
            continuation: None,
        }));
        result
    }

    pub(crate) fn reserve_preparing(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutorResult<()> {
        let chat_id = ChatId::parse_str(chat)?;
        if !self.state.registry.has_chat(&chat_id) {
            // Hidden starts do not expose Stop or an open producer.
            return Ok(());
        }
        let Some(run) = attempt.identity().turn_id else {
            return Ok(());
        };
        self.for_chat(chat)?
            .install_attempt(&run, Some(Rc::downgrade(attempt)))?;
        Ok(())
    }

    pub(crate) fn stop_producer_run(
        &self,
        chat: &str,
        marker: StopPosition,
    ) -> LocalBoxFuture<'static, ExecutorResult<OwnerStop>> {
        let result = self.offer_stop(chat, marker);
        async move {
            let completion = result?;
            completion.result.clone().await.map_err(shared_error)
        }
        .boxed_local()
    }

    fn offer_stop(&self, chat: &str, marker: StopPosition) -> ExecutorResult<Rc<StopCompletion>> {
        let owner = self.for_chat(chat)?;
        let completion = Rc::new(StopCompletion::new(marker));
        let offered = owner
            .slot
            .order
            .borrow_mut()
            .offer_stop(owner.slot.identity.incarnation, &completion);
        let (marker, completion) = match offered.map_err(producer_refusal)? {
            StopOffer::Admitted(marker) => (marker, completion),
            StopOffer::Coalesced { marker, completion } => (marker, completion),
        };
        debug_assert_eq!(marker.ticket.owner, owner.slot.identity);
        owner.slot.wake.notify_one();
        owner.pump();
        Ok(completion)
    }

    pub(crate) fn fail_producer_run(
        &self,
        chat: &str,
        run: &str,
        source: ProducerFailureSource,
        error: AgentRunFailureDetail,
    ) -> ExecutorResult<()> {
        let owner = self.for_chat(chat)?;
        let generation = owner
            .slot
            .attempt
            .borrow()
            .as_ref()
            .filter(|attempt| attempt.run_id == run)
            .map(|attempt| attempt.generation);
        let Some(generation) = generation else {
            return Ok(());
        };
        let control = match source {
            ProducerFailureSource::Run => Control::CoreRunFailure(generation),
            ProducerFailureSource::LostLaunch => Control::LaunchSettled(generation),
        };
        let result = Rc::new(RefCell::new(None));
        let binding = owner.slot.producer.borrow().clone();
        let offered = owner.slot.order.borrow_mut().offer_run_control(
            owner.slot.identity.incarnation,
            control,
            ControlWork::Fail {
                binding,
                run_id: run.into(),
                error,
                result: result.clone(),
            },
        );
        match offered {
            Ok(_) => {}
            Err(rejected) if rejected.reason == super::Refusal::AdmissionClosed => return Ok(()),
            Err(rejected) => return Err(producer_refusal(rejected.reason)),
        }
        owner.slot.wake.notify_one();
        owner.pump();
        let settled = result.take();
        settled.unwrap_or(Ok(()))
    }

    pub(crate) fn fail_producer_binding(
        &self,
        chat: &str,
        lease: &ProducerLease,
        failure: Option<(String, AgentRunFailureDetail)>,
        abort: Option<StopAbort>,
    ) -> ExecutorResult<()> {
        if let Some((owner, result)) = self.offer_binding_failure(chat, lease, failure, abort)? {
            owner.pump();
            return result.take().unwrap_or(Ok(()));
        }
        Ok(())
    }

    pub(crate) fn enqueue_binding_failure(
        &self,
        chat: &str,
        lease: &ProducerLease,
        failure: Option<(String, AgentRunFailureDetail)>,
    ) -> ExecutorResult<()> {
        self.offer_binding_failure(chat, lease, failure, None)
            .map(|_| ())
    }

    fn offer_binding_failure(
        &self,
        chat: &str,
        lease: &ProducerLease,
        failure: Option<(String, AgentRunFailureDetail)>,
        abort: Option<StopAbort>,
    ) -> ExecutorResult<Option<(ChatOwner, SyncResult)>> {
        let owner = self.for_chat(chat)?;
        let binding = owner
            .slot
            .producer
            .borrow()
            .as_ref()
            .filter(|binding| std::ptr::eq(binding.lease.as_ref(), lease))
            .cloned();
        let Some(binding) = binding else {
            return Ok(None);
        };
        let result = Rc::new(RefCell::new(None));
        let offered = owner.slot.order.borrow_mut().fail_binding(
            owner.slot.identity.incarnation,
            binding.epoch,
            ControlWork::BindingFailure {
                binding,
                failure,
                abort,
                result: result.clone(),
            },
        );
        match offered {
            Ok(_) => {
                owner.slot.wake.notify_one();
                Ok(Some((owner, result)))
            }
            Err(rejected) if rejected.reason == super::Refusal::Stale => Ok(None),
            Err(rejected) => Err(producer_refusal(rejected.reason)),
        }
    }

    pub(crate) fn claim_permission(
        &self,
        action: &ChatTransientControlAction,
    ) -> ExecutorResult<Box<dyn RouterPermissionClaim>> {
        let owner = self.for_chat(&action.chat_id)?;
        owner.pump();
        let binding = owner
            .slot
            .producer
            .borrow()
            .clone()
            .ok_or(LedgerError::PermissionNotActionable)?;
        let turn = owner
            .slot
            .attempt
            .borrow()
            .as_ref()
            .map(|attempt| attempt.generation)
            .ok_or(LedgerError::PermissionNotActionable)?;
        let reservation = owner
            .slot
            .order
            .borrow_mut()
            .reserve_permission(owner.slot.identity.incarnation, turn, binding.epoch)
            .map_err(|_| LedgerError::PermissionNotActionable)?;
        let claim = match self.state.writer.claim_permission(action) {
            Ok(claim) => claim,
            Err(error) => {
                owner
                    .slot
                    .order
                    .borrow_mut()
                    .release_reservation(reservation);
                owner.slot.wake.notify_one();
                return Err(error);
            }
        };
        Ok(Box::new(PermissionClaim {
            owner,
            reservation: Some(reservation),
            claim,
        }))
    }

    pub(crate) fn retire_producer_attempt(&self, chat: &str, run: &str) {
        let Ok(chat_id) = ChatId::parse_str(chat) else {
            return;
        };
        let slot = self.state.slots.borrow().get(&chat_id).cloned();
        if let Some(slot) = slot {
            let owner = ChatOwner {
                chat_id,
                slot,
                supervisor: self.state.clone(),
            };
            let matches = owner
                .slot
                .attempt
                .borrow()
                .as_ref()
                .is_some_and(|attempt| attempt.matches(run));
            if matches {
                owner.retire_attempt();
                owner.slot.wake.notify_one();
            }
        }
    }

    pub(crate) fn take_terminal_return(&self, chat: &str, run: &str) -> Option<TerminalReturn> {
        let chat_id = ChatId::parse_str(chat).ok()?;
        let slot = self.state.slots.borrow().get(&chat_id)?.clone();
        let reservation = slot
            .attempt
            .borrow_mut()
            .as_mut()
            .filter(|attempt| attempt.matches(run))?
            .continuation
            .take()?;
        Some(TerminalReturn {
            owner: ChatOwner {
                chat_id,
                slot,
                supervisor: self.state.clone(),
            },
            reservation: Some(reservation),
        })
    }
}

impl ChatOwner {
    fn install_attempt(
        &self,
        run: &str,
        preparing: Option<Weak<QueueExecutionAttempt>>,
    ) -> ExecutorResult<TurnGen> {
        let generation = TurnGen(allocate_id(&self.supervisor.next_turn_gen));
        self.slot
            .order
            .borrow_mut()
            .install_attempt(self.slot.identity.incarnation, generation)
            .map_err(producer_refusal)?;
        self.slot.attempt.replace(Some(OwnerAttempt {
            generation,
            run_id: run.into(),
            preparing,
            continuation: None,
        }));
        Ok(generation)
    }

    fn publish(&self, epoch: BindingEpoch, work: LocalProducerWork) -> ExecutorResult<()> {
        if self.supervisor.producer_ingress_sealed.get() {
            return Err(TranscriptSinkClosedError.into());
        }
        debug_assert!(
            !self.slot.pumping.get(),
            "recursive synchronous producer settlement"
        );
        if self.slot.pumping.get() {
            return Err(TranscriptSinkClosedError.into());
        }
        let binding = self
            .slot
            .producer
            .borrow()
            .as_ref()
            .filter(|binding| binding.epoch == epoch)
            .cloned()
            .ok_or(TranscriptSinkClosedError)?;
        let result = Rc::new(RefCell::new(None));
        let offered = self.slot.order.borrow_mut().offer_inline(
            self.slot.identity.incarnation,
            epoch,
            Box::new(LocalFrame {
                binding,
                work,
                result: result.clone(),
            }),
        );
        offered.map_err(|rejected| producer_refusal(rejected.reason))?;
        self.slot.wake.notify_one();
        self.pump();
        let settled = result.take();
        settled.unwrap_or_else(|| Err("Producer frame was admitted but not settled inline".into()))
    }

    fn lease_closed(&self, epoch: BindingEpoch, lease: &ProducerLease) {
        let binding = self
            .slot
            .producer
            .borrow()
            .as_ref()
            .filter(|binding| binding.epoch == epoch && std::ptr::eq(binding.lease.as_ref(), lease))
            .cloned();
        let Some(binding) = binding else {
            return;
        };
        let _ = self
            .slot
            .order
            .borrow_mut()
            .close_binding(self.slot.identity.incarnation, epoch);
        self.slot.producer.replace(None);
        self.supervisor
            .writer
            .detach_producer(&binding.target, lease);
        self.retire_attempt();
        self.slot.wake.notify_one();
    }

    pub(super) fn settle_frame(&self, ticket: Ticket, frame: LocalFrame) {
        let LocalFrame {
            binding,
            work,
            result,
        } = frame;
        let registered = self.apply_producer(
            ticket,
            TerminalRetirement::AfterFanout,
            || {},
            || match work {
                LocalProducerWork::Event(event) => self
                    .supervisor
                    .writer
                    .register_producer_event(&binding.target, event),
                LocalProducerWork::Gap => self
                    .supervisor
                    .writer
                    .register_producer_gap(&binding.target),
            },
        );
        result.replace(Some(registered.and_then(AppliedProducer::provider_reply)));
    }

    pub(super) fn settle_remote(&self, ticket: Ticket, delivery: RemoteFrame) {
        #[cfg(feature = "test-support")]
        if let Some(capture) = self
            .supervisor
            .remote_charge_at_settlement
            .borrow_mut()
            .as_mut()
        {
            capture.push((
                self.chat_id.clone(),
                self.supervisor.remote_budget.workspace_bytes_for_test(),
            ));
        }
        use AgentProducerControlEvent::{
            LaunchSettled, PublicationFailed, PublicationGap, Started, Steerable,
        };
        use AgentProducerNotificationEvent::{Control, Provider};
        use RemoteProducerDisposition as Proof;

        let RemoteFrame {
            frame,
            binding,
            receipt,
            route,
        } = delivery;
        if !self.may_apply(ticket) || !receipt.can_settle() {
            let disposition = if self.may_apply(ticket) {
                Disposition::NoOp
            } else {
                Disposition::Fenced
            };
            let _ = self.finish(ticket, disposition);
            return;
        }
        let mut reply = RemoteProducerSettlement {
            disposition: Proof::Failed,
            preceding_gap_registered: false,
            finished_launch: None,
            failure: None,
        };
        let mut abort = None;
        let mut abort_after_commit = None;

        let result = (|| -> ExecutorResult<()> {
            if frame.missing_before.is_some() {
                self.register_remote_gap(ticket, &binding)?;
                reply.preceding_gap_registered = true;
            }
            let event = decode_remote_event(&frame, &garcon_base::log::create_logger("chat-owner"));
            drop(frame);
            let launch = finished_launch(&event);
            let mut gap = false;
            let mut control = None;
            let applied = match event {
                Control(PublicationGap) => {
                    if !reply.preceding_gap_registered {
                        self.register_remote_gap(ticket, &binding)?;
                    }
                    gap = true;
                    self.producer_without_body(ticket, Disposition::NoOp, Ok(()))?
                }
                Control(PublicationFailed { error }) => {
                    reply.failure = Some(error.clone());
                    let run = self
                        .slot
                        .attempt
                        .borrow()
                        .as_ref()
                        .map(|attempt| attempt.run_id.clone());
                    // Terminal callbacks can remove the native handle before registration returns.
                    abort = run.as_deref().and_then(|run| route.capture_publication_abort(run));
                    self.apply_producer(
                        ticket,
                        TerminalRetirement::Inline,
                        || {},
                        || match run {
                            Some(run) => self.supervisor.writer.register_core_terminal(
                                &binding.target,
                                &run,
                                RunOutcome::Failed,
                                Some(error),
                            ),
                            None => Ok(ProducerSettlement::NoOp),
                        },
                    )?
                }
                Control(LaunchSettled {
                    run_id,
                    outcome: AgentLaunchOutcome::Failed { error },
                }) => self.apply_producer(
                    ticket,
                    TerminalRetirement::AfterFanout,
                    || {},
                    || {
                        self.supervisor.writer.register_core_terminal(
                            &binding.target,
                            &run_id,
                            RunOutcome::Failed,
                            Some(error),
                        )
                    },
                )?,
                Control(event) => {
                    let apply = match &event {
                        Started { run_id } | Steerable { run_id } => self
                            .slot
                            .attempt
                            .borrow()
                            .as_ref()
                            .filter(|attempt| attempt.matches(run_id))
                            .is_some_and(|attempt| {
                                self.slot.order.borrow().run_is_live(attempt.generation)
                            }),
                        LaunchSettled { .. } => true, // A stale successful launch still needs its origin abort.
                        _ => return Err("Unexpected producer publication control".into()),
                    };
                    if apply {
                        control = Some(event);
                    }
                    self.producer_without_body(ticket, Disposition::NoOp, Ok(()))?
                }
                Provider(event) => self.apply_producer(
                    ticket,
                    TerminalRetirement::AfterFanout,
                    || {},
                    || match self.supervisor.writer.register_producer_event(&binding.target, event) {
                        Err(error) if storage_failure(error.as_ref()) == Disposition::PreCommitFailure
                            && self.may_apply(ticket) => {
                            route.report(error.as_ref());
                            let failure = AgentRunFailureDetail {
                                code: "OUTCOME_UNKNOWN".into(),
                                message: Some(garcon_base::executor_disconnect::EXECUTOR_DISCONNECTED_MID_TURN.into()),
                            };
                            reply.failure = Some(failure.clone());
                            let run = self.slot.attempt.borrow().as_ref().map(|attempt| attempt.run_id.clone());
                            abort = run.as_deref().and_then(|run| route.capture_publication_abort(run));
                            match run {
                                Some(run) => self.supervisor.writer.register_core_terminal(&binding.target, &run, RunOutcome::Failed, Some(failure)),
                                None => Ok(ProducerSettlement::NoOp),
                            }
                        }
                        result => result,
                    },
                )?,
            };
            if !gap {
                binding.gap_reported.set(false);
            }
            if applied.settlement.disposition == Disposition::Committed {
                abort_after_commit = abort.take();
            }
            reply.preceding_gap_registered |= applied.settlement.gap_registered && !gap;
            if applied.settlement.proves_body() && reply.failure.is_none() {
                reply.disposition = if gap {
                    Proof::Gap
                } else if applied.settlement.disposition == Disposition::Committed {
                    Proof::Registered
                } else {
                    Proof::NoOp
                };
                reply.finished_launch = launch;
            }
            if let Some(run) = &reply.finished_launch {
                route.finished(run);
            }
            if let Some(event) = control {
                route.control(event)?;
            }
            applied.result
        })();
        if let Err(error) = result {
            let mut order = self.slot.order.borrow_mut();
            if order.disposed() < ticket.seq {
                let disposition = if order.may_apply(ticket) == Ok(true) {
                    storage_failure(error.as_ref())
                } else {
                    Disposition::Fenced
                };
                if let Ok(settlement) = order.finish(ticket, disposition) {
                    reply.preceding_gap_registered |= settlement.gap_registered;
                }
            }
            drop(order);
            if storage_failure(error.as_ref()) == Disposition::Unknown {
                self.fence_writes();
            }
            route.report(error.as_ref());
        }
        let failed = reply.disposition == Proof::Failed;
        if failed {
            let _ = self
                .slot
                .order
                .borrow_mut()
                .close_binding(self.slot.identity.incarnation, binding.epoch);
        }
        // complete() can synchronously offer launch reconciliation or binding controls.
        receipt.settle(reply);
        if let Some(abort) = abort_after_commit {
            abort();
        }
        if failed {
            let _ = binding.lease.close();
        }
    }

    fn register_remote_gap(&self, ticket: Ticket, binding: &BoundProducer) -> ExecutorResult<()> {
        if !binding.gap_reported.get() {
            self.supervisor
                .writer
                .register_producer_gap(&binding.target)?;
            binding.gap_reported.set(true);
        }
        let mut order = self.slot.order.borrow_mut();
        order
            .known_commit(ticket, Effect::Gap)
            .and_then(|()| order.registered(ticket, Effect::Gap))
            .map_err(|error| format!("Invalid remote gap settlement: {error:?}").into())
    }

    fn apply_producer(
        &self,
        ticket: Ticket,
        retirement: TerminalRetirement,
        positioned: impl FnOnce(),
        apply: impl FnOnce() -> ExecutorResult<ProducerSettlement>,
    ) -> ExecutorResult<AppliedProducer> {
        if !self.may_apply(ticket) {
            return self.producer_without_body(
                ticket,
                Disposition::Fenced,
                Err(TranscriptSinkClosedError.into()),
            );
        }
        match contain_sync("chat_owner.producer_commit", apply) {
            Ok(Ok(ProducerSettlement::NoOp)) => {
                self.producer_without_body(ticket, Disposition::NoOp, Ok(()))
            }
            Ok(Ok(ProducerSettlement::Registered(committed))) => {
                let terminal = committed.terminal_run().and_then(|run| {
                    self.slot
                        .attempt
                        .borrow()
                        .as_ref()
                        .filter(|attempt| attempt.run_id == run)
                        .map(|attempt| attempt.generation)
                });
                let settlement = self.finish_with(ticket, Disposition::Committed, |order| {
                    if let Some(generation) = terminal {
                        match retirement {
                            TerminalRetirement::Inline => {
                                let _ = order.terminal_committed(ticket, generation)?;
                            }
                            TerminalRetirement::AfterFanout => {
                                let continuation = order
                                    .defer_terminal(ticket, generation)
                                    .map_err(|_| super::TransitionError::WrongProgress)?;
                                if let Some(attempt) = self.slot.attempt.borrow_mut().as_mut() {
                                    attempt.continuation = Some(continuation);
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
                positioned();
                Ok(AppliedProducer {
                    settlement,
                    result: self.run_registered_callbacks(committed),
                })
            }
            Ok(Err(error)) => {
                let disposition = match storage_failure(error.as_ref()) {
                    Disposition::PreCommitFailure if !self.may_apply(ticket) => Disposition::Fenced,
                    disposition => disposition,
                };
                self.producer_without_body(ticket, disposition, Err(error))
            }
            Err(panic) => {
                let result = contained_result(
                    &garcon_base::log::create_logger("chat-owner"),
                    "producer commit failed",
                    Err(panic),
                );
                self.producer_without_body(ticket, Disposition::Unknown, result)
            }
        }
    }

    fn producer_without_body(
        &self,
        ticket: Ticket,
        disposition: Disposition,
        result: ExecutorResult<()>,
    ) -> ExecutorResult<AppliedProducer> {
        let settlement = self.finish_with(ticket, disposition, |_| Ok(()))?;
        Ok(AppliedProducer { settlement, result })
    }

    fn run_registered_callbacks(
        &self,
        commit: garcon_ledger::service::RegisteredProducer,
    ) -> ExecutorResult<()> {
        // A callback may offer work, but cannot start another pump.
        contained_result(
            &garcon_base::log::create_logger("chat-owner"),
            "producer post-commit callback failed",
            contain_sync("chat_owner.producer_after_commit", || {
                self.supervisor.writer.after_producer_commit(commit)
            }),
        )
    }

    pub(super) fn settle_control(&self, ticket: Ticket, command: ControlWork) {
        match command {
            ControlWork::Fail {
                binding,
                run_id,
                error,
                result,
            } => {
                let committed = self.apply_producer(
                    ticket,
                    TerminalRetirement::AfterFanout,
                    || {},
                    || match binding {
                        Some(binding) => self.supervisor.writer.register_core_terminal(
                            &binding.target,
                            &run_id,
                            RunOutcome::Failed,
                            Some(error),
                        ),
                        None => Ok(ProducerSettlement::NoOp),
                    },
                );
                result.replace(Some(committed.and_then(AppliedProducer::provider_reply)));
            }
            ControlWork::LeaseClose(binding) => {
                let applies = self.may_apply(ticket);
                let _ = self.finish(
                    ticket,
                    if applies {
                        Disposition::NoOp
                    } else {
                        Disposition::Fenced
                    },
                );
                if applies {
                    let _ = binding.lease.close();
                }
            }
            ControlWork::BindingFailure {
                binding,
                failure,
                abort,
                result,
            } => {
                let applies = self.may_apply(ticket);
                let settled = self.apply_producer(
                    ticket,
                    TerminalRetirement::Inline,
                    || {},
                    || match failure {
                        Some((run, error)) => self.supervisor.writer.register_core_terminal(
                            &binding.target,
                            &run,
                            RunOutcome::Failed,
                            Some(error),
                        ),
                        None => Ok(ProducerSettlement::NoOp),
                    },
                );
                if settled
                    .as_ref()
                    .is_ok_and(|applied| applied.settlement.disposition == Disposition::Committed)
                    && let Some(abort) = abort
                {
                    abort();
                }
                let closed = if applies {
                    binding.lease.close()
                } else {
                    Ok(())
                };
                result.replace(Some(
                    settled
                        .and_then(AppliedProducer::provider_reply)
                        .and(closed),
                ));
            }
            ControlWork::RunHook(callback) => {
                let applies = self.may_apply(ticket);
                let settled = self.finish(
                    ticket,
                    if applies {
                        Disposition::NoOp
                    } else {
                        Disposition::Fenced
                    },
                );
                if settled.is_ok() {
                    let logger = garcon_base::log::create_logger("chat-owner");
                    if let Err(error) = contained_result(
                        &logger,
                        "producer run hook failed",
                        contain_sync("chat_owner.run_hook", || callback(applies)),
                    ) {
                        use garcon_base::log::Logger;
                        logger.warn(&format!("Producer run hook failed: {error}"));
                    }
                }
            }
            ControlWork::Permission {
                claim,
                decision,
                result,
            } => {
                result.replace(Some(self.settle_permission(ticket, &claim, decision)));
            }
            ControlWork::TerminalReturn(result) => {
                let current = self.may_apply(ticket);
                let settled = self.finish(
                    ticket,
                    if current {
                        Disposition::NoOp
                    } else {
                        Disposition::Fenced
                    },
                );
                if current && settled.is_ok() {
                    self.retire_attempt();
                }
                result.replace(Some(settled));
            }
        }
    }

    fn settle_permission(
        &self,
        ticket: Ticket,
        claim: &Rc<PermissionResolutionClaim>,
        decision: PermissionReturn,
    ) -> ExecutorResult<()> {
        let committed = matches!(decision, PermissionReturn::Complete(_));
        if !self.may_apply(ticket) {
            self.finish(ticket, Disposition::Fenced)?;
            return PermissionReturn::on_stale(committed);
        }
        let result = contain_sync("chat_owner.permission", || match decision {
            PermissionReturn::Complete(decision) => self
                .supervisor
                .writer
                .complete_permission(claim, decision)
                .map(|_| ()),
            PermissionReturn::Abandon => self.supervisor.writer.abandon_permission(claim),
            PermissionReturn::Retire => {
                self.supervisor.writer.retire_permission(claim);
                Ok(())
            }
        });
        match result {
            Ok(Ok(())) => self.finish(
                ticket,
                if committed {
                    Disposition::Committed
                } else {
                    Disposition::NoOp
                },
            ),
            Ok(Err(error)) => {
                self.finish(ticket, storage_failure(error.as_ref()))?;
                Err(error)
            }
            Err(panic) => {
                self.finish(ticket, Disposition::Unknown)?;
                contained_result(
                    &garcon_base::log::create_logger("chat-owner"),
                    "permission settlement failed",
                    Err(panic),
                )
            }
        }
    }

    pub(super) fn settle_stop(&self, marker: StopMarker, completion: &StopCompletion) {
        let target = self.slot.order.borrow().stop_target(marker);
        let result = match target {
            Ok(StopTarget::Running(generation)) => {
                let run_id = self
                    .slot
                    .attempt
                    .borrow()
                    .as_ref()
                    .filter(|attempt| attempt.generation == generation)
                    .map(|attempt| attempt.run_id.clone());
                let binding = self.slot.producer.borrow().clone();
                if let (Some(run_id), Some(binding)) = (run_id, binding) {
                    let result = self.apply_producer(
                        marker.ticket,
                        TerminalRetirement::Inline,
                        || {
                            self.retire_generation(generation);
                            completion.positioned(true, Some(&run_id));
                        },
                        || {
                            self.supervisor.writer.register_core_terminal(
                                &binding.target,
                                &run_id,
                                RunOutcome::Interrupted,
                                None,
                            )
                        },
                    );
                    result.and_then(|applied| match applied.settlement.disposition {
                        Disposition::Committed => {
                            if let Err(error) = applied.result {
                                use garcon_base::log::Logger;
                                garcon_base::log::create_logger("chat-owner")
                                    .warn(&format!("Post-commit Stop callback failed: {error}"));
                            }
                            Ok(OwnerStop::new(true, Some(run_id)))
                        }
                        Disposition::NoOp => {
                            self.retire_generation(generation);
                            Ok(self.idle_stop())
                        }
                        _ => applied.provider_reply().map(|()| self.idle_stop()),
                    })
                } else {
                    self.finish(marker.ticket, Disposition::NoOp)
                        .map(|()| self.idle_stop())
                }
            }
            Ok(StopTarget::Preparing(_)) => self
                .finish(marker.ticket, Disposition::NoOp)
                .map(|()| OwnerStop::new(true, None)),
            Ok(StopTarget::Idle) => self
                .finish(marker.ticket, Disposition::NoOp)
                .map(|()| self.idle_stop()),
            Err(_) => self
                .finish(marker.ticket, Disposition::Fenced)
                .and_then(|()| Err(self.fenced_row())),
        };
        completion.positioned(result.as_ref().is_ok_and(|stop| stop.interrupted), None);
        let result = result.map(|stop| stop.with_abort(completion.abort.take()));
        if let Some(reply) = completion.reply.take() {
            let _ = reply.send(result);
        }
    }

    fn idle_stop(&self) -> OwnerStop {
        OwnerStop::new(false, None)
    }

    fn retire_attempt(&self) {
        if let Some(attempt) = self.slot.attempt.take() {
            let _ = self
                .slot
                .order
                .borrow_mut()
                .retire_attempt(self.slot.identity.incarnation, attempt.generation);
            self.supervisor
                .writer
                .discard_producer_run(self.chat_id.as_str(), &attempt.run_id);
        }
    }

    fn retire_generation(&self, turn: TurnGen) {
        let current = self
            .slot
            .attempt
            .borrow()
            .as_ref()
            .map(|attempt| attempt.generation);
        if current == Some(turn) {
            self.retire_attempt();
        }
    }

    pub(super) fn fence_writes(&self) {
        let incarnation = self.slot.identity.incarnation;
        if self.supervisor.current(&self.chat_id, incarnation) {
            self.supervisor
                .fenced_incarnations
                .borrow_mut()
                .insert(incarnation);
            // Abandonment must capture pending permissions before lease close or silent retirement clears them.
            if let Err(error) = self
                .supervisor
                .writer
                .abandon_producer_run(self.chat_id.as_str())
            {
                garcon_base::log::create_logger("chat-owner")
                    .warn(&format!("Unable to abandon fenced transcript run: {error}"));
            }
        }
        self.retire_attempt();
        let binding = self.slot.producer.borrow().clone();
        if let Some(binding) = binding {
            let _ = binding.lease.close();
        }
    }

    pub(super) fn seal_producer_ingress(&self) {
        let incarnation = self.slot.identity.incarnation;
        let binding = self.slot.producer.borrow().clone();
        if let Some(binding) = binding {
            let offered = self.slot.order.borrow_mut().seal_binding(
                incarnation,
                binding.epoch,
                ControlWork::LeaseClose(binding.clone()),
            );
            if offered.is_err() && !self.slot.order.borrow().binding_can_settle(binding.epoch) {
                let _ = binding.lease.close();
            }
        }
        self.slot.wake.notify_one();
    }

    pub(super) fn prepare_final_seal(&self) {
        let incarnation = self.slot.identity.incarnation;
        let _ = self.slot.order.borrow_mut().revoke_returns(incarnation);
        self.retire_attempt();
        // INFALLIBLE: ingress is sealed and no attempt or reservation survives.
        self.slot
            .order
            .borrow_mut()
            .seal(incarnation)
            .expect("final owner seal requires retired attempts and returns");
        self.slot.wake.notify_one();
    }
}

fn producer_refusal(reason: super::Refusal) -> Box<dyn std::error::Error> {
    match reason {
        super::Refusal::Fenced => RowRefusal::Fenced.error(),
        _ => TranscriptSinkClosedError.into(),
    }
}
