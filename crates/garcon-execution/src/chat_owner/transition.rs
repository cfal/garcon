//! Ordering state only. Dequeue transfers the payload, not settlement authority.
//! The caller owns the wake permit, the pump guard and domain-specific revalidation.

use std::collections::VecDeque;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Incarnation(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SlotId(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TurnGen(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BindingEpoch(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LinkGen(pub u64);
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct AdmitSeq(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Identity {
    pub incarnation: Incarnation,
    pub slot: SlotId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Ticket {
    pub owner: Identity,
    pub seq: AdmitSeq,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Refusal {
    Sealed,
    Stale,
    Fenced,
    AdmissionClosed,
    ActiveAttempt,
    DataFull,
    ControlOccupied,
    SequenceExhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
    Sealed,
    Fenced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RunPhase {
    Preparing,
    Running,
    Terminal,
}

struct Attempt {
    generation: TurnGen,
    phase: RunPhase,
    admission_closed: bool,
}

// An epoch survives compatible link replacement; the link generation fences new offers only.
struct Binding {
    epoch: BindingEpoch,
    link: LinkGen,
    accepting: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Control {
    CoreRunFailure(TurnGen),
    LaunchSettled(TurnGen),
    Started(TurnGen),
    Steerable(TurnGen),
    BindingFailure(BindingEpoch),
    LeaseClose(BindingEpoch),
    PermissionCompletion(TurnGen, BindingEpoch),
    TerminalContinuation(TurnGen),
}

impl Control {
    fn run_target(self) -> Option<TurnGen> {
        match self {
            Self::CoreRunFailure(turn)
            | Self::LaunchSettled(turn)
            | Self::Started(turn)
            | Self::Steerable(turn) => Some(turn),
            _ => None,
        }
    }

    fn belongs_to_turn(self, turn: TurnGen) -> bool {
        matches!(self, Self::PermissionCompletion(t, _) | Self::TerminalContinuation(t) if turn == t)
    }

    fn belongs_to_binding(self, binding: BindingEpoch) -> bool {
        matches!(self, Self::PermissionCompletion(_, b) if binding == b)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ReservationKey {
    owner: Identity,
    control: Control,
    id: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Reservation(ReservationKey);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StopMarker {
    pub target: Option<TurnGen>,
    pub through: AdmitSeq,
    pub ticket: Ticket,
}

#[derive(Debug)]
pub(super) enum StopOffer<S> {
    Admitted(StopMarker),
    Coalesced { marker: StopMarker, completion: S },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StopTarget {
    Idle,
    Preparing(TurnGen),
    Running(TurnGen),
}

pub(super) trait Payloads {
    type Row;
    type Inline;
    type Remote;
    type RemoteCredit;
    type Control;
    type Stop: Clone;
}

pub(super) enum Command<P: Payloads> {
    Row(P::Row),
    Inline {
        binding: BindingEpoch,
        frame: P::Inline,
    },
    Remote {
        binding: BindingEpoch,
        frame: P::Remote,
    },
    Control {
        control: Control,
        command: P::Control,
    },
    Stop {
        marker: StopMarker,
        completion: P::Stop,
    },
}

pub(super) struct Rejected<P: Payloads> {
    pub reason: Refusal,
    pub command: Command<P>,
}

impl<P: Payloads> std::fmt::Debug for Rejected<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rejected")
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

type Offer<P> = Result<Ticket, Rejected<P>>;

pub(super) const fn ready_entry_size<P: Payloads>() -> usize {
    std::mem::size_of::<Ready<P>>()
}

struct Ready<P: Payloads> {
    seq: AdmitSeq,
    command: Command<P>,
    credit: Option<P::RemoteCredit>,
}

struct ControlQueue<P: Payloads> {
    waiting: Vec<ReservationKey>,
    ready: VecDeque<Ready<P>>,
}

impl<P: Payloads> ControlQueue<P> {
    fn new() -> Self {
        Self {
            waiting: Vec::new(),
            ready: VecDeque::new(),
        }
    }

    fn head(&self) -> Option<AdmitSeq> {
        self.ready.front().map(|entry| entry.seq)
    }

    fn queued_stop(&self) -> Option<(StopMarker, P::Stop)> {
        self.ready.iter().find_map(|entry| match &entry.command {
            Command::Stop { marker, completion } => Some((*marker, completion.clone())),
            _ => None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Progress {
    Started,
    GapKnown,
    GapRegistered,
    BodyKnown { gap: bool },
    BodyRegistered { gap: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Effect {
    Gap,
    Body,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActiveKind {
    Row,
    Inline(BindingEpoch),
    Remote(BindingEpoch),
    Control(Control),
    Stop(StopMarker),
}

struct InFlight<P: Payloads> {
    seq: AdmitSeq,
    kind: ActiveKind,
    progress: Progress,
    _credit: Option<P::RemoteCredit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Disposition {
    NoOp,
    PreCommitFailure,
    Fenced,
    Committed,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Settlement {
    pub gap_registered: bool,
    pub disposition: Disposition,
}

impl Settlement {
    pub fn proves_body(self) -> bool {
        matches!(self.disposition, Disposition::NoOp | Disposition::Committed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TransitionError {
    NotHead,
    WrongProgress,
    Fenced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IdleDecision {
    Drain,
    Park,
    Retire,
    Stale,
}

pub(super) struct Transition<P: Payloads> {
    identity: Identity,
    phase: Phase,
    admitted: AdmitSeq,
    disposed: AdmitSeq,
    last_reservation: u64,
    attempt: Option<Attempt>,
    binding: Option<Binding>,
    data: VecDeque<Ready<P>>,
    controls: ControlQueue<P>,
    in_flight: Option<InFlight<P>>,
    inline_pending: bool,
}

impl<P: Payloads> Transition<P> {
    pub fn new(identity: Identity) -> Self {
        Self {
            identity,
            phase: Phase::Open,
            admitted: AdmitSeq::default(),
            disposed: AdmitSeq::default(),
            last_reservation: 0,
            attempt: None,
            binding: None,
            data: VecDeque::new(),
            controls: ControlQueue::new(),
            in_flight: None,
            inline_pending: false,
        }
    }

    fn check_incarnation(&self, incarnation: Incarnation) -> Result<(), Refusal> {
        if incarnation != self.identity.incarnation {
            return Err(Refusal::Stale);
        }
        Ok(())
    }

    fn check_offer(&self, incarnation: Incarnation) -> Result<(), Refusal> {
        self.check_incarnation(incarnation)?;
        match self.phase {
            Phase::Open => Ok(()),
            Phase::Sealed => Err(Refusal::Sealed),
            Phase::Fenced => Err(Refusal::Fenced),
        }
    }

    fn ticket(&self, seq: AdmitSeq) -> Ticket {
        Ticket {
            owner: self.identity,
            seq,
        }
    }

    fn next_seq(&self) -> Result<AdmitSeq, Refusal> {
        self.admitted
            .0
            .checked_add(1)
            .map(AdmitSeq)
            .ok_or(Refusal::SequenceExhausted)
    }

    fn current_attempt(&self, turn: TurnGen) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.generation == turn)
    }

    pub fn attempt_admits(&self, turn: TurnGen) -> bool {
        self.phase == Phase::Open
            && self.attempt.as_ref().is_some_and(|attempt| {
                attempt.generation == turn
                    && !attempt.admission_closed
                    && attempt.phase != RunPhase::Terminal
            })
    }

    pub fn install_attempt(
        &mut self,
        incarnation: Incarnation,
        turn: TurnGen,
    ) -> Result<(), Refusal> {
        self.check_offer(incarnation)?;
        if self.attempt.is_some()
            || self.controls.queued_stop().is_some()
            || self
                .in_flight
                .as_ref()
                .is_some_and(|entry| matches!(entry.kind, ActiveKind::Stop(_)))
        {
            return Err(Refusal::ControlOccupied);
        }
        self.attempt = Some(Attempt {
            generation: turn,
            phase: RunPhase::Preparing,
            admission_closed: false,
        });
        Ok(())
    }

    pub fn begin_run(&mut self, incarnation: Incarnation, turn: TurnGen) -> Result<(), Refusal> {
        self.check_offer(incarnation)?;
        if !self.attempt_admits(turn) {
            return Err(Refusal::AdmissionClosed);
        }
        let Some(attempt) = self.attempt.as_mut() else {
            return Err(Refusal::Stale);
        };
        if attempt.phase != RunPhase::Preparing {
            return Err(Refusal::Stale);
        }
        attempt.phase = RunPhase::Running;
        Ok(())
    }

    fn check_terminal(&self, ticket: Ticket) -> Result<(), TransitionError> {
        if !matches!(
            self.active(ticket)?.progress,
            Progress::BodyRegistered { .. }
        ) {
            return Err(TransitionError::WrongProgress);
        }
        Ok(())
    }

    // Already-admitted terminals use the live run, not the earlier Stop admission fence.
    pub fn run_is_live(&self, turn: TurnGen) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|a| a.generation == turn && a.phase == RunPhase::Running)
    }

    pub fn terminal_committed(
        &mut self,
        ticket: Ticket,
        turn: TurnGen,
    ) -> Result<bool, TransitionError> {
        self.check_terminal(ticket)?;
        let Some(attempt) = self
            .attempt
            .as_mut()
            .filter(|attempt| attempt.generation == turn)
        else {
            return Ok(false);
        };
        if attempt.phase != RunPhase::Running {
            return Ok(false);
        }
        attempt.phase = RunPhase::Terminal;
        Ok(true)
    }

    // Stop and compensated starts retire inline and never reserve a Q2 continuation.
    pub fn defer_terminal(
        &mut self,
        ticket: Ticket,
        turn: TurnGen,
    ) -> Result<Reservation, Refusal> {
        self.check_offer(ticket.owner.incarnation)?;
        self.check_terminal(ticket).map_err(|_| Refusal::Stale)?;
        if !self.run_is_live(turn) {
            return Err(Refusal::Stale);
        }
        let reservation = self.reserve(Control::TerminalContinuation(turn))?;
        if let Some(attempt) = &mut self.attempt {
            attempt.phase = RunPhase::Terminal;
        }
        Ok(reservation)
    }

    pub fn retire_attempt(
        &mut self,
        incarnation: Incarnation,
        turn: TurnGen,
    ) -> Result<bool, Refusal> {
        self.check_incarnation(incarnation)?;
        if !self.current_attempt(turn) {
            return Ok(false);
        }
        self.attempt = None;
        self.controls
            .waiting
            .retain(|r| !r.control.belongs_to_turn(turn));
        Ok(true)
    }

    pub fn install_binding(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
        link: LinkGen,
    ) -> Result<(), Refusal> {
        self.check_offer(incarnation)?;
        if self.binding.is_some() {
            return Err(Refusal::ControlOccupied);
        }
        self.binding = Some(Binding {
            epoch,
            link,
            accepting: true,
        });
        Ok(())
    }

    pub fn replace_link(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
        old: LinkGen,
        new: LinkGen,
    ) -> Result<bool, Refusal> {
        self.check_offer(incarnation)?;
        let Some(binding) = self
            .binding
            .as_mut()
            .filter(|b| b.epoch == epoch && b.link == old && b.accepting)
        else {
            return Ok(false);
        };
        binding.link = new;
        Ok(true)
    }

    pub fn binding_can_settle(&self, epoch: BindingEpoch) -> bool {
        self.phase != Phase::Fenced && self.binding.as_ref().is_some_and(|b| b.epoch == epoch)
    }

    fn control_is_current(&self, control: Control) -> bool {
        match control {
            Control::CoreRunFailure(turn)
            | Control::LaunchSettled(turn)
            | Control::Started(turn)
            | Control::Steerable(turn) => self.attempt.as_ref().is_some_and(|attempt| {
                attempt.generation == turn && attempt.phase != RunPhase::Terminal
            }),
            Control::BindingFailure(epoch) | Control::LeaseClose(epoch) => {
                self.binding_can_settle(epoch)
            }
            Control::PermissionCompletion(turn, epoch) => {
                self.run_is_live(turn) && self.binding_can_settle(epoch)
            }
            Control::TerminalContinuation(turn) => self
                .attempt
                .as_ref()
                .is_some_and(|a| a.generation == turn && a.phase == RunPhase::Terminal),
        }
    }

    // The CLI workflow has already charged this payload and transfers its credit with it.
    pub fn offer_row(&mut self, incarnation: Incarnation, row: P::Row) -> Offer<P> {
        self.push(
            Command::Row(row),
            self.check_offer(incarnation).map(|()| None),
        )
    }

    pub fn offer_inline(
        &mut self,
        incarnation: Incarnation,
        binding: BindingEpoch,
        frame: P::Inline,
    ) -> Offer<P> {
        let check = self.check_offer(incarnation).and_then(|()| {
            self.check_ingress(binding, None)?;
            if self.inline_pending || self.in_flight.is_some() {
                return Err(Refusal::ControlOccupied);
            }
            Ok(None)
        });
        let seq = self.push(Command::Inline { binding, frame }, check)?;
        self.inline_pending = true;
        Ok(seq)
    }

    pub fn offer_remote_with<Input>(
        &mut self,
        incarnation: Incarnation,
        binding: BindingEpoch,
        link: LinkGen,
        input: Input,
        build_frame: impl FnOnce(Input) -> Result<(P::RemoteCredit, P::Remote), (Refusal, Input)>,
    ) -> Result<Ticket, (Refusal, Input)> {
        let seq = match self
            .check_offer(incarnation)
            .and_then(|()| self.check_ingress(binding, Some(link)))
            .and_then(|()| self.next_seq())
        {
            Ok(seq) => seq,
            Err(reason) => return Err((reason, input)),
        };
        let (credit, frame) = build_frame(input)?;
        let command = Command::Remote { binding, frame };
        Ok(self.push_ready(seq, command, Some(credit)))
    }

    fn check_ingress(&self, epoch: BindingEpoch, link: Option<LinkGen>) -> Result<(), Refusal> {
        if self.binding.as_ref().is_some_and(|b| {
            b.epoch == epoch && b.accepting && link.is_none_or(|link| b.link == link)
        }) {
            Ok(())
        } else {
            Err(Refusal::Stale)
        }
    }

    fn push(
        &mut self,
        command: Command<P>,
        checked: Result<Option<P::RemoteCredit>, Refusal>,
    ) -> Offer<P> {
        // The caller must dispose of refused payloads after releasing the owner's borrow.
        let (seq, credit) = match checked.and_then(|credit| Ok((self.next_seq()?, credit))) {
            Ok(next) => next,
            Err(reason) => return Err(Rejected { reason, command }),
        };
        Ok(self.push_ready(seq, command, credit))
    }

    fn push_ready(
        &mut self,
        seq: AdmitSeq,
        command: Command<P>,
        credit: Option<P::RemoteCredit>,
    ) -> Ticket {
        let queue = if matches!(command, Command::Stop { .. } | Command::Control { .. }) {
            &mut self.controls.ready
        } else {
            &mut self.data
        };
        queue.push_back(Ready {
            seq,
            command,
            credit,
        });
        self.admitted = seq;
        self.ticket(seq)
    }

    fn control_occupied(&self, control: Control) -> bool {
        self.controls.waiting.iter().any(|r| r.control == control)
            || self.controls.ready.iter().any(|entry| {
                matches!(entry.command,
                Command::Control { control: other, .. } if other == control)
            })
            || self
                .in_flight
                .as_ref()
                .is_some_and(|active| active.kind == ActiveKind::Control(control))
    }

    #[cfg(feature = "test-support")]
    pub(super) fn waiting_returns_for_test(&self) -> usize {
        self.controls.waiting.len()
    }

    pub fn reserve_permission(
        &mut self,
        incarnation: Incarnation,
        turn: TurnGen,
        binding: BindingEpoch,
    ) -> Result<Reservation, Refusal> {
        self.check_offer(incarnation)?;
        let control = Control::PermissionCompletion(turn, binding);
        if !self.return_is_current(control) {
            return Err(Refusal::Stale);
        }
        self.reserve(control)
    }

    fn return_is_current(&self, control: Control) -> bool {
        self.control_is_current(control)
            && !matches!(control, Control::PermissionCompletion(turn, _) if !self.attempt_admits(turn))
    }

    fn reserve(&mut self, control: Control) -> Result<Reservation, Refusal> {
        if self.control_occupied(control) {
            return Err(Refusal::ControlOccupied);
        }
        let id = self
            .last_reservation
            .checked_add(1)
            .ok_or(Refusal::SequenceExhausted)?;
        self.last_reservation = id;
        let reservation = ReservationKey {
            owner: self.identity,
            control,
            id,
        };
        self.controls.waiting.push(reservation);
        Ok(Reservation(reservation))
    }

    pub fn release_reservation(&mut self, reservation: Reservation) -> bool {
        let Some(index) = self
            .controls
            .waiting
            .iter()
            .position(|key| *key == reservation.0)
        else {
            return false;
        };
        self.controls.waiting.swap_remove(index);
        true
    }

    pub fn revoke_returns(&mut self, incarnation: Incarnation) -> Result<Vec<Control>, Refusal> {
        self.check_incarnation(incarnation)?;
        Ok(self
            .controls
            .waiting
            .drain(..)
            .map(|key| key.control)
            .collect())
    }

    pub fn complete_return(&mut self, reservation: Reservation, command: P::Control) -> Offer<P> {
        let key = reservation.0;
        let released = self.release_reservation(reservation);
        let check = self.check_offer(key.owner.incarnation).and_then(|()| {
            if !released || !self.return_is_current(key.control) {
                return Err(Refusal::Stale);
            }
            Ok(None)
        });
        self.push(
            Command::Control {
                control: key.control,
                command,
            },
            check,
        )
    }

    fn check_control(&self, control: Control) -> Result<(), Refusal> {
        if !self.control_is_current(control) {
            return Err(Refusal::Stale);
        }
        if self.control_occupied(control) {
            return Err(Refusal::ControlOccupied);
        }
        Ok(())
    }

    pub fn offer_run_control(
        &mut self,
        incarnation: Incarnation,
        control: Control,
        command: P::Control,
    ) -> Offer<P> {
        let check = self.check_offer(incarnation).and_then(|()| {
            let turn = control.run_target().ok_or(Refusal::Stale)?;
            if !self.attempt_admits(turn) {
                return Err(Refusal::AdmissionClosed);
            }
            self.check_control(control).map(|()| None)
        });
        self.push(Command::Control { control, command }, check)
    }

    // Overflow closes ingress but not the admitted prefix's right to settle.
    pub fn fail_binding(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
        command: P::Control,
    ) -> Offer<P> {
        self.close_ingress(incarnation, epoch, Control::BindingFailure(epoch), command)
    }

    // Shutdown stops new offers without invalidating the admitted producer prefix.
    pub fn seal_binding(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
        command: P::Control,
    ) -> Offer<P> {
        self.close_ingress(incarnation, epoch, Control::LeaseClose(epoch), command)
    }

    fn close_ingress(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
        control: Control,
        command: P::Control,
    ) -> Offer<P> {
        let check = self
            .check_offer(incarnation)
            .and_then(|()| {
                if !self.binding_can_settle(epoch) {
                    Err(Refusal::Stale)
                } else if matches!(control, Control::BindingFailure(_)) {
                    self.check_ingress(epoch, None)
                } else {
                    Ok(())
                }
            })
            .and_then(|()| self.check_control(control))
            .map(|()| None);
        let seq = self.push(Command::Control { control, command }, check)?;
        if let Some(binding) = &mut self.binding {
            binding.accepting = false;
        }
        Ok(seq)
    }

    // Legacy view-changing workflows need the fence now, not at the queued cleanup.
    pub fn close_binding(
        &mut self,
        incarnation: Incarnation,
        epoch: BindingEpoch,
    ) -> Result<(), Refusal> {
        self.check_incarnation(incarnation)?;
        if self.phase == Phase::Fenced {
            return Err(Refusal::Fenced);
        }
        if !self.binding_can_settle(epoch) {
            return Err(Refusal::Stale);
        }
        self.retire_binding(epoch);
        Ok(())
    }

    fn retire_binding(&mut self, epoch: BindingEpoch) {
        if self.binding_can_settle(epoch) {
            self.binding = None;
            self.controls
                .waiting
                .retain(|r| !r.control.belongs_to_binding(epoch));
        }
    }

    pub fn offer_stop(
        &mut self,
        incarnation: Incarnation,
        completion: &P::Stop,
    ) -> Result<StopOffer<P::Stop>, Refusal> {
        self.check_offer(incarnation)?;
        if let Some((marker, completion)) = self.controls.queued_stop() {
            return Ok(StopOffer::Coalesced { marker, completion });
        }
        let target = self
            .attempt
            .as_ref()
            .filter(|a| a.phase != RunPhase::Terminal)
            .map(|a| a.generation);
        let marker = StopMarker {
            target,
            through: self.admitted,
            ticket: self.ticket(self.next_seq()?),
        };
        self.push(
            Command::Stop {
                marker,
                completion: completion.clone(),
            },
            Ok(None),
        )
        .map_err(|r| r.reason)?;
        if let Some(attempt) = &mut self.attempt {
            attempt.admission_closed = true;
        }
        Ok(StopOffer::Admitted(marker))
    }

    pub fn stop_target(&self, marker: StopMarker) -> Result<StopTarget, TransitionError> {
        if self.disposed != marker.through
            || self
                .in_flight
                .as_ref()
                .is_none_or(|head| head.kind != ActiveKind::Stop(marker))
        {
            return Err(TransitionError::NotHead);
        }
        if self.phase == Phase::Fenced {
            return Err(TransitionError::Fenced);
        }
        let Some(attempt) = self
            .attempt
            .as_ref()
            .filter(|a| Some(a.generation) == marker.target)
        else {
            return Ok(StopTarget::Idle);
        };
        Ok(match attempt.phase {
            RunPhase::Preparing => StopTarget::Preparing(attempt.generation),
            RunPhase::Running => StopTarget::Running(attempt.generation),
            RunPhase::Terminal => StopTarget::Idle,
        })
    }

    pub fn start_next(&mut self) -> Option<(Ticket, Command<P>)> {
        if self.in_flight.is_some() {
            return None;
        }
        let lane = match (
            self.data.front().map(|entry| entry.seq),
            self.controls.head(),
        ) {
            (Some(data), Some(control)) if control < data => &mut self.controls.ready,
            (None, Some(_)) => &mut self.controls.ready,
            _ => &mut self.data,
        };
        let Ready {
            seq,
            command,
            credit,
        } = lane.pop_front()?;
        let retained = lane.len().max(8);
        if lane.capacity() / 2 > retained {
            lane.shrink_to(retained);
        }
        let kind = match &command {
            Command::Row(_) => ActiveKind::Row,
            Command::Inline { binding, .. } => ActiveKind::Inline(*binding),
            Command::Remote { binding, .. } => ActiveKind::Remote(*binding),
            Command::Control { control, .. } => ActiveKind::Control(*control),
            Command::Stop { marker, .. } => ActiveKind::Stop(*marker),
        };
        self.in_flight = Some(InFlight {
            seq,
            kind,
            progress: Progress::Started,
            _credit: credit,
        });
        Some((self.ticket(seq), command))
    }

    fn active(&self, ticket: Ticket) -> Result<&InFlight<P>, TransitionError> {
        self.in_flight
            .as_ref()
            .filter(|active| ticket.owner == self.identity && active.seq == ticket.seq)
            .ok_or(TransitionError::NotHead)
    }

    pub fn may_apply(&self, ticket: Ticket) -> Result<bool, TransitionError> {
        let active = self.active(ticket)?;
        if self.phase == Phase::Fenced {
            return Ok(false);
        }
        Ok(match active.kind {
            ActiveKind::Inline(binding) | ActiveKind::Remote(binding) => {
                self.binding_can_settle(binding)
            }
            ActiveKind::Control(control) => self.control_is_current(control),
            _ => true,
        })
    }

    pub fn known_commit(&mut self, ticket: Ticket, effect: Effect) -> Result<(), TransitionError> {
        if !self.may_apply(ticket)? {
            return Err(TransitionError::Fenced);
        }
        let active = self.active_mut(ticket)?;
        active.progress = match (active.progress, effect) {
            (Progress::Started, Effect::Gap) if matches!(active.kind, ActiveKind::Remote(_)) => {
                Progress::GapKnown
            }
            (Progress::Started, Effect::Body) => Progress::BodyKnown { gap: false },
            (Progress::GapRegistered, Effect::Body) => Progress::BodyKnown { gap: true },
            _ => return Err(TransitionError::WrongProgress),
        };
        Ok(())
    }

    pub fn registered(&mut self, ticket: Ticket, effect: Effect) -> Result<(), TransitionError> {
        let active = self.active_mut(ticket)?;
        active.progress = match (active.progress, effect) {
            (Progress::GapKnown, Effect::Gap) => Progress::GapRegistered,
            (Progress::BodyKnown { gap }, Effect::Body) => Progress::BodyRegistered { gap },
            _ => return Err(TransitionError::WrongProgress),
        };
        Ok(())
    }

    fn active_mut(&mut self, ticket: Ticket) -> Result<&mut InFlight<P>, TransitionError> {
        self.in_flight
            .as_mut()
            .filter(|active| ticket.owner == self.identity && active.seq == ticket.seq)
            .ok_or(TransitionError::NotHead)
    }

    pub fn finish(
        &mut self,
        ticket: Ticket,
        disposition: Disposition,
    ) -> Result<Settlement, TransitionError> {
        let active = self.active(ticket)?;
        let before_body = matches!(active.progress, Progress::Started | Progress::GapRegistered);
        let valid = match disposition {
            Disposition::Committed => matches!(active.progress, Progress::BodyRegistered { .. }),
            Disposition::Fenced => before_body && !self.may_apply(ticket)?,
            Disposition::NoOp | Disposition::PreCommitFailure => {
                before_body && self.may_apply(ticket)?
            }
            Disposition::Unknown => true,
        };
        if !valid {
            return Err(TransitionError::WrongProgress);
        }
        let gap_registered = matches!(
            active.progress,
            Progress::GapRegistered
                | Progress::BodyKnown { gap: true }
                | Progress::BodyRegistered { gap: true }
        );
        match active.kind {
            ActiveKind::Inline(_) => self.inline_pending = false,
            ActiveKind::Remote(epoch) if disposition == Disposition::PreCommitFailure => {
                self.retire_binding(epoch);
            }
            ActiveKind::Control(Control::BindingFailure(epoch) | Control::LeaseClose(epoch)) => {
                self.retire_binding(epoch);
            }
            _ => {}
        }
        self.in_flight = None;
        self.disposed = ticket.seq;
        if disposition == Disposition::Unknown {
            self.fence(self.identity);
        }
        Ok(Settlement {
            gap_registered,
            disposition,
        })
    }

    pub fn disposed(&self) -> AdmitSeq {
        self.disposed
    }

    #[cfg(feature = "test-support")]
    pub fn queued_stop_for_test(&self) -> Option<StopMarker> {
        self.controls.queued_stop().map(|(marker, _)| marker)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_rows(&self) -> usize {
        self.data
            .iter()
            .filter(|entry| matches!(entry.command, Command::Row(_)))
            .count()
    }

    // Final seal is not run abandonment. The coordinator first disposes of any surviving attempt.
    pub fn seal(&mut self, incarnation: Incarnation) -> Result<(), Refusal> {
        self.check_incarnation(incarnation)?;
        if !self.controls.waiting.is_empty() || self.binding.as_ref().is_some_and(|b| b.accepting) {
            return Err(Refusal::ControlOccupied);
        }
        if self.attempt.is_some() {
            return Err(Refusal::ActiveAttempt);
        }
        if self.phase == Phase::Open {
            self.phase = Phase::Sealed;
        }
        Ok(())
    }

    pub fn fence(&mut self, identity: Identity) -> bool {
        if identity != self.identity {
            return false;
        }
        self.phase = Phase::Fenced;
        self.inline_pending = false;
        self.binding = None;
        self.attempt = None;
        self.controls.waiting.clear();
        // Ready tickets, including Stop, still drain with a fenced disposition.
        // They can no longer receive coalesced offers or apply effects.
        true
    }

    pub fn can_retire(&self, identity: Identity) -> bool {
        self.identity == identity
            && self.attempt.is_none()
            && self.binding.is_none()
            && self.data.is_empty()
            && self.controls.ready.is_empty()
            && self.controls.waiting.is_empty()
            && self.in_flight.is_none()
    }

    pub fn idle_decision(&self, identity: Identity) -> IdleDecision {
        if self.identity != identity {
            return IdleDecision::Stale;
        }
        if self.in_flight.is_none() && (!self.data.is_empty() || self.controls.head().is_some()) {
            return IdleDecision::Drain;
        }
        if self.can_retire(identity) {
            IdleDecision::Retire
        } else {
            IdleDecision::Park
        }
    }
}
