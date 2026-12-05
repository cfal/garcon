use super::*;
use std::{
    cell::Cell,
    ops::{Deref, DerefMut},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Usage {
    pub items: usize,
    pub bytes: usize,
}

#[derive(Clone)]
pub(super) struct RemoteBudget {
    used: Rc<Cell<Usage>>,
    limit: Usage,
}

impl RemoteBudget {
    pub fn new(limit: Usage) -> Self {
        Self {
            used: Rc::default(),
            limit,
        }
    }

    pub fn used(&self) -> Usage {
        self.used.get()
    }

    fn next(&self, bytes: usize) -> Result<Usage, Refusal> {
        let used = self.used();
        let items = used.items.checked_add(1).ok_or(Refusal::DataFull)?;
        let bytes = used.bytes.checked_add(bytes).ok_or(Refusal::DataFull)?;
        if items > self.limit.items || bytes > self.limit.bytes {
            return Err(Refusal::DataFull);
        }
        Ok(Usage { items, bytes })
    }

    fn release(&self, bytes: usize) {
        let used = self.used();
        self.used.set(Usage {
            items: used.items - 1,
            bytes: used.bytes - bytes,
        });
    }
}

struct RemoteCredit {
    chat: RemoteBudget,
    workspace: RemoteBudget,
    bytes: usize,
}

impl RemoteCredit {
    fn take(chat: &RemoteBudget, workspace: &RemoteBudget, bytes: usize) -> Result<Self, Refusal> {
        let chat_next = chat.next(bytes)?;
        let workspace_next = workspace.next(bytes)?;
        chat.used.set(chat_next);
        workspace.used.set(workspace_next);
        Ok(Self {
            chat: chat.clone(),
            workspace: workspace.clone(),
            bytes,
        })
    }
}

impl Drop for RemoteCredit {
    fn drop(&mut self) {
        self.chat.release(self.bytes);
        self.workspace.release(self.bytes);
    }
}

mod bounded;

const FIRST: Identity = Identity {
    incarnation: Incarnation(1),
    slot: SlotId(1),
};
const SUCCESSOR: Identity = Identity {
    incarnation: Incarnation(2),
    slot: SlotId(2),
};
const TURN: TurnGen = TurnGen(1);
const EPOCH: BindingEpoch = BindingEpoch(1);
const OLD_LINK: LinkGen = LinkGen(1);
const NEW_LINK: LinkGen = LinkGen(2);
const LIMIT: Usage = Usage { items: 1, bytes: 4 };

struct TestPayloads;

impl Payloads for TestPayloads {
    type Row = &'static str;
    type Inline = &'static str;
    type Remote = &'static str;
    type RemoteCredit = RemoteCredit;
    type Control = &'static str;
    type Stop = Rc<str>;
}

struct Machine {
    transition: Transition<TestPayloads>,
    remote: RemoteBudget,
    workspace_remote: RemoteBudget,
}

impl Deref for Machine {
    type Target = Transition<TestPayloads>;

    fn deref(&self) -> &Self::Target {
        &self.transition
    }
}

impl DerefMut for Machine {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.transition
    }
}

impl Machine {
    fn new(identity: Identity, remote: RemoteBudget, workspace_remote: RemoteBudget) -> Self {
        Self {
            transition: Transition::new(identity),
            remote,
            workspace_remote,
        }
    }

    fn offer_remote_with(
        &mut self,
        incarnation: Incarnation,
        binding: BindingEpoch,
        link: LinkGen,
        bytes: usize,
        build: impl FnOnce() -> &'static str,
    ) -> Result<Ticket, Refusal> {
        self.transition
            .offer_remote_with(incarnation, binding, link, (), |()| {
                let credit = RemoteCredit::take(&self.remote, &self.workspace_remote, bytes)
                    .map_err(|reason| (reason, ()))?;
                Ok((credit, build()))
            })
            .map_err(|(reason, ())| reason)
    }

    fn offer_remote(
        &mut self,
        incarnation: Incarnation,
        binding: BindingEpoch,
        link: LinkGen,
        bytes: usize,
        frame: &'static str,
    ) -> Offer<TestPayloads> {
        self.offer_remote_with(incarnation, binding, link, bytes, || frame)
            .map_err(|reason| Rejected {
                reason,
                command: Command::Remote { binding, frame },
            })
    }
}

fn machine(id: Identity) -> Machine {
    Machine::new(id, RemoteBudget::new(LIMIT), RemoteBudget::new(LIMIT))
}

fn install_run(owner: &mut Machine) {
    let incarnation = owner.identity.incarnation;
    owner.install_binding(incarnation, EPOCH, OLD_LINK).unwrap();
    owner.install_attempt(incarnation, TURN).unwrap();
    owner.begin_run(incarnation, TURN).unwrap();
}

fn take(owner: &mut Machine, expected: Ticket) -> Command<TestPayloads> {
    let (ticket, command) = owner.start_next().unwrap();
    assert_eq!(ticket, expected);
    command
}

fn register_body(owner: &mut Machine, ticket: Ticket) {
    owner.known_commit(ticket, Effect::Body).unwrap();
    owner.registered(ticket, Effect::Body).unwrap();
}

fn admitted(offer: StopOffer<Rc<str>>) -> StopMarker {
    let StopOffer::Admitted(marker) = offer else {
        panic!("expected new Stop: {offer:?}")
    };
    marker
}

#[track_caller]
fn refusal(offer: Offer<TestPayloads>, expected: Refusal) -> Command<TestPayloads> {
    let rejected = offer.unwrap_err();
    assert_eq!(rejected.reason, expected);
    rejected.command
}

#[test]
fn remote_payload_is_materialized_only_after_both_budgets_are_charged() {
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let chat = owner.remote.clone();
    let workspace = owner.workspace_remote.clone();
    let inc = FIRST.incarnation;
    let ticket = owner
        .offer_remote_with(inc, EPOCH, OLD_LINK, LIMIT.bytes, || {
            assert_eq!(chat.used(), LIMIT);
            assert_eq!(workspace.used(), LIMIT);
            "admitted"
        })
        .unwrap();
    take(&mut owner, ticket);
    assert_eq!(
        owner.offer_remote_with(inc, EPOCH, OLD_LINK, 1, || panic!("copied a refused frame")),
        Err(Refusal::DataFull)
    );
    assert_eq!(
        owner.offer_remote_with(inc, EPOCH, NEW_LINK, 1, || panic!(
            "copied an old-link frame"
        )),
        Err(Refusal::Stale)
    );
    owner.finish(ticket, Disposition::NoOp).unwrap();

    let failed = catch_unwind(AssertUnwindSafe(|| {
        owner.offer_remote_with(inc, EPOCH, OLD_LINK, 1, || {
            panic!("frame materialization failed")
        })
    }));
    assert!(failed.is_err());
    assert_eq!(chat.used(), Usage::default());
    assert_eq!(workspace.used(), Usage::default());
    let next = owner.offer_remote(inc, EPOCH, OLD_LINK, 1, "next").unwrap();
    assert_eq!(next.seq, AdmitSeq(ticket.seq.0 + 1));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Item {
    Row,
    Terminal,
    Stop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Row,
    Producer,
    Stop,
    Task,
    Commit,
    Register,
    Finish,
    Reconnect,
}

const STEPS: [Step; 8] = [
    Step::Row,
    Step::Producer,
    Step::Stop,
    Step::Task,
    Step::Commit,
    Step::Register,
    Step::Finish,
    Step::Reconnect,
];

// The oracle is a single admission log, not a second implementation of the queues.
// Publisher identity and byte charge are inferred from that log and the consumed prefix.
struct Schedule {
    owner: Machine,
    remote: bool,
    order: Vec<Item>,
    disposed: usize,
    active: Option<Stage>,
    live_run: bool,
    link: LinkGen,
    stop: Option<StopMarker>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Taken,
    Committed,
    Registered,
}

impl Schedule {
    fn new(remote: bool) -> Self {
        let mut owner = machine(FIRST);
        install_run(&mut owner);
        Self {
            owner,
            remote,
            order: Vec::new(),
            disposed: 0,
            active: None,
            live_run: true,
            link: OLD_LINK,
            stop: None,
        }
    }

    fn allowed(&self, step: Step) -> bool {
        match step {
            Step::Row => !self.order.contains(&Item::Row),
            Step::Producer => {
                !self.order.contains(&Item::Terminal) && (self.remote || self.active.is_none())
            }
            Step::Stop => !self.order.contains(&Item::Stop),
            Step::Task => self.active.is_none() && self.disposed < self.order.len(),
            Step::Commit => self.active == Some(Stage::Taken) && self.appends(),
            Step::Register => self.active == Some(Stage::Committed),
            Step::Finish => {
                self.active == Some(Stage::Registered)
                    || (self.active == Some(Stage::Taken) && !self.appends())
            }
            Step::Reconnect => self.remote && self.link == OLD_LINK,
        }
    }

    fn ticket(n: usize) -> Ticket {
        Ticket {
            owner: FIRST,
            seq: AdmitSeq(n as u64 + 1),
        }
    }

    fn appends(&self) -> bool {
        self.order[self.disposed] == Item::Row || self.live_run
    }

    fn apply(&mut self, step: Step) {
        assert!(self.allowed(step));
        let next = Self::ticket(self.order.len());
        let current = Self::ticket(self.disposed);
        match step {
            Step::Row => {
                assert_eq!(
                    self.owner.offer_row(FIRST.incarnation, "row").unwrap(),
                    next
                );
                self.order.push(Item::Row);
            }
            Step::Producer => {
                let offer = if self.remote {
                    self.owner.offer_remote(
                        FIRST.incarnation,
                        EPOCH,
                        self.link,
                        LIMIT.bytes,
                        "terminal",
                    )
                } else {
                    self.owner
                        .offer_inline(FIRST.incarnation, EPOCH, "terminal")
                };
                assert_eq!(offer.unwrap(), next);
                self.order.push(Item::Terminal);
                if !self.remote {
                    while self.disposed < self.order.len() {
                        self.apply(Step::Task);
                        if self.appends() {
                            self.apply(Step::Commit);
                            self.apply(Step::Register);
                        }
                        self.apply(Step::Finish);
                    }
                }
            }
            Step::Stop => {
                let marker = admitted(
                    self.owner
                        .offer_stop(FIRST.incarnation, &Rc::from("stop"))
                        .unwrap(),
                );
                assert_eq!(marker.ticket, next);
                assert_eq!(marker.through, AdmitSeq(self.order.len() as u64));
                assert!(!self.owner.attempt_admits(TURN));
                self.order.push(Item::Stop);
                self.stop = Some(marker);
            }
            Step::Task => {
                let item = match take(&mut self.owner, current) {
                    Command::Row("row") => Item::Row,
                    Command::Inline {
                        binding: EPOCH,
                        frame: "terminal",
                    } if !self.remote => Item::Terminal,
                    Command::Remote {
                        binding: EPOCH,
                        frame: "terminal",
                    } if self.remote => Item::Terminal,
                    Command::Stop { marker, completion } => {
                        assert_eq!(Some(marker), self.stop);
                        assert_eq!(completion.as_ref(), "stop");
                        let target = if self.live_run {
                            StopTarget::Running(TURN)
                        } else {
                            StopTarget::Idle
                        };
                        assert_eq!(self.owner.stop_target(marker), Ok(target));
                        Item::Stop
                    }
                    _ => panic!("unknown payload"),
                };
                assert_eq!(item, self.order[self.disposed]);
                assert!(self.owner.start_next().is_none());
                assert_eq!(self.owner.may_apply(current), Ok(true));
                self.active = Some(Stage::Taken);
            }
            Step::Commit => {
                assert_eq!(
                    self.owner.registered(current, Effect::Body),
                    Err(TransitionError::WrongProgress)
                );
                self.owner.known_commit(current, Effect::Body).unwrap();
                self.active = Some(Stage::Committed);
            }
            Step::Register => {
                assert_eq!(
                    self.owner.finish(current, Disposition::Committed),
                    Err(TransitionError::WrongProgress)
                );
                self.owner.registered(current, Effect::Body).unwrap();
                self.active = Some(Stage::Registered);
            }
            Step::Finish => {
                let item = self.order[self.disposed];
                let outcome = if self.active == Some(Stage::Registered) {
                    if item != Item::Row {
                        assert_eq!(self.owner.terminal_committed(current, TURN), Ok(true));
                        self.live_run = false;
                    }
                    Disposition::Committed
                } else {
                    Disposition::NoOp
                };
                let report = self.owner.finish(current, outcome).unwrap();
                assert_eq!(
                    report,
                    Settlement {
                        gap_registered: false,
                        disposition: outcome
                    }
                );
                self.disposed += 1;
                self.active = None;
            }
            Step::Reconnect => {
                assert_eq!(
                    self.owner
                        .replace_link(FIRST.incarnation, EPOCH, OLD_LINK, NEW_LINK),
                    Ok(true)
                );
                self.link = NEW_LINK;
                refusal(
                    self.owner
                        .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 1, "old link"),
                    Refusal::Stale,
                );
            }
        }
        self.check();
    }

    fn check(&self) {
        assert_eq!(self.owner.disposed(), AdmitSeq(self.disposed as u64));
        assert_eq!(self.owner.run_is_live(TURN), self.live_run);
        let usage = if self.remote && self.order[self.disposed..].contains(&Item::Terminal) {
            LIMIT
        } else {
            Usage::default()
        };
        assert_eq!(self.owner.remote.used(), usage);
        assert_eq!(self.owner.workspace_remote.used(), usage);
    }
}

fn explore(remote: bool, trace: &mut Vec<Step>, prefixes: &mut usize, depth: &mut usize) {
    let mut schedule = Schedule::new(remote);
    *prefixes += 1;
    *depth = (*depth).max(trace.len());
    let next = catch_unwind(AssertUnwindSafe(|| {
        for &step in trace.iter() {
            schedule.apply(step);
        }
        STEPS
            .into_iter()
            .filter(|&s| schedule.allowed(s))
            .collect::<Vec<_>>()
    }));
    let Ok(next) = next else {
        let mode = if remote { "remote" } else { "inline" };
        let actions = trace
            .iter()
            .map(|s| format!("{s:?}"))
            .collect::<Vec<_>>()
            .join(",");
        panic!(
            "Replay: GARCON_OWNER_SCHEDULE={mode}:{actions} cargo test -p garcon-execution bounded_orders -- --nocapture"
        );
    };
    for step in next {
        trace.push(step);
        explore(remote, trace, prefixes, depth);
        trace.pop();
    }
}

#[test]
fn bounded_orders() {
    if let Ok(trace) = std::env::var("GARCON_OWNER_SCHEDULE") {
        let (mode, trace) = trace.split_once(':').expect("mode:action,action,...");
        assert!(matches!(mode, "inline" | "remote"));
        let mut schedule = Schedule::new(mode == "remote");
        for action in trace.split(',') {
            schedule.apply(
                STEPS
                    .into_iter()
                    .find(|s| format!("{s:?}") == action)
                    .expect("known action"),
            );
        }
        return;
    }
    for remote in [false, true] {
        let (mut prefixes, mut depth) = (0, 0);
        explore(remote, &mut Vec::new(), &mut prefixes, &mut depth);
        println!(
            "{}: {prefixes} reachable prefixes, depth {depth}",
            if remote { "remote" } else { "inline" }
        );
    }
}

#[test]
fn retirement_rechecks_offers_and_rejects_old_returns() {
    let mut explored = 0;
    for new in [
        Identity {
            incarnation: FIRST.incarnation,
            slot: SlotId(2),
        },
        SUCCESSOR,
    ] {
        for wake_before_recheck in [false, true] {
            for old_return_before_new_work in [false, true] {
                explored += 1;
                let mut owner = machine(FIRST);
                let old_work = owner.offer_row(FIRST.incarnation, "first").unwrap();
                assert!(matches!(take(&mut owner, old_work), Command::Row("first")));
                assert_eq!(owner.idle_decision(FIRST), IdleDecision::Park);
                if wake_before_recheck {
                    let ready = owner.offer_row(FIRST.incarnation, "wake").unwrap();
                    assert_eq!(owner.idle_decision(FIRST), IdleDecision::Park);
                    owner.finish(old_work, Disposition::NoOp).unwrap();
                    assert_eq!(owner.idle_decision(FIRST), IdleDecision::Drain);
                    assert!(matches!(take(&mut owner, ready), Command::Row("wake")));
                    owner.finish(ready, Disposition::NoOp).unwrap();
                } else {
                    owner.finish(old_work, Disposition::NoOp).unwrap();
                }
                assert_eq!(owner.idle_decision(FIRST), IdleDecision::Retire);

                let mut successor = machine(new);
                if old_return_before_new_work {
                    assert_eq!(
                        successor.finish(old_work, Disposition::NoOp),
                        Err(TransitionError::NotHead)
                    );
                }
                let new_work = successor.offer_row(new.incarnation, "successor").unwrap();
                assert_eq!(new_work.seq, old_work.seq);
                take(&mut successor, new_work);
                assert_eq!(successor.idle_decision(FIRST), IdleDecision::Stale);
                assert!(!successor.fence(FIRST));
                assert_eq!(
                    successor.finish(old_work, Disposition::NoOp),
                    Err(TransitionError::NotHead)
                );
                assert_eq!(successor.disposed(), AdmitSeq(0));
                successor.finish(new_work, Disposition::NoOp).unwrap();
                assert_eq!(successor.idle_decision(new), IdleDecision::Retire);
            }
        }
    }
    println!("{explored} wake/recheck and replacement schedules");
}

#[test]
fn replaced_incarnation_drains_its_own_admitted_credit() {
    for old_first in [false, true] {
        let workspace = RemoteBudget::new(Usage { items: 2, bytes: 8 });
        let mut old = Machine::new(FIRST, RemoteBudget::new(LIMIT), workspace.clone());
        let mut new = Machine::new(SUCCESSOR, RemoteBudget::new(LIMIT), workspace.clone());
        install_run(&mut old);
        let old_return = old
            .reserve_permission(FIRST.incarnation, TURN, EPOCH)
            .unwrap();
        let old_work = old
            .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 4, "old")
            .unwrap();
        take(&mut old, old_work);
        assert!(old.fence(FIRST));
        install_run(&mut new);
        let fresh_return = new
            .reserve_permission(SUCCESSOR.incarnation, TURN, EPOCH)
            .unwrap();
        let new_work = new
            .offer_remote(SUCCESSOR.incarnation, EPOCH, OLD_LINK, 4, "new")
            .unwrap();
        assert_eq!(old_work.seq, new_work.seq);
        take(&mut new, new_work);
        assert!(!old.can_retire(FIRST));
        refusal(new.complete_return(old_return, "old"), Refusal::Stale);
        assert_eq!(
            new.finish(old_work, Disposition::Fenced),
            Err(TransitionError::NotHead)
        );
        assert_eq!(workspace.used(), Usage { items: 2, bytes: 8 });
        let finish_old = |owner: &mut Machine| {
            assert_eq!(
                owner.known_commit(old_work, Effect::Body),
                Err(TransitionError::Fenced)
            );
            assert!(
                !owner
                    .finish(old_work, Disposition::Fenced)
                    .unwrap()
                    .proves_body()
            );
            assert_eq!(owner.idle_decision(FIRST), IdleDecision::Retire);
        };
        let finish_new = |owner: &mut Machine| {
            register_body(owner, new_work);
            assert!(
                owner
                    .finish(new_work, Disposition::Committed)
                    .unwrap()
                    .proves_body()
            );
        };
        if old_first {
            finish_old(&mut old);
            assert_eq!(new.remote.used(), LIMIT);
            finish_new(&mut new);
        } else {
            finish_new(&mut new);
            assert_eq!(old.remote.used(), LIMIT);
            finish_old(&mut old);
        }
        assert_eq!(workspace.used(), Usage::default());
        assert!(new.release_reservation(fresh_return));
    }
}

#[test]
fn reserved_returns_do_not_create_holes_or_reuse_authority() {
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let permission = owner
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    assert_eq!(
        owner.reserve_permission(FIRST.incarnation, TURN, EPOCH),
        Err(Refusal::ControlOccupied)
    );
    assert_eq!(owner.seal(FIRST.incarnation), Err(Refusal::ControlOccupied));
    assert_eq!(owner.idle_decision(FIRST), IdleDecision::Park);
    let row = owner.offer_row(FIRST.incarnation, "first").unwrap();
    assert_eq!(row.seq, AdmitSeq(1));
    assert_eq!(
        owner.replace_link(FIRST.incarnation, EPOCH, OLD_LINK, NEW_LINK),
        Ok(true)
    );
    let completion = owner.complete_return(permission, "decision").unwrap();
    assert_eq!(completion.seq, AdmitSeq(2));
    take(&mut owner, row);
    owner.finish(row, Disposition::NoOp).unwrap();
    assert!(matches!(
        take(&mut owner, completion),
        Command::Control {
            command: "decision",
            ..
        }
    ));
    owner.finish(completion, Disposition::NoOp).unwrap();

    let old_pending = owner
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    let marker = admitted(
        owner
            .offer_stop(FIRST.incarnation, &Rc::from("stop"))
            .unwrap(),
    );
    let late = refusal(
        owner.complete_return(old_pending, "late decision"),
        Refusal::Stale,
    );
    assert!(matches!(
        late,
        Command::Control {
            command: "late decision",
            ..
        }
    ));
    assert!(owner.controls.waiting.is_empty());
    take(&mut owner, marker.ticket);
    assert_eq!(owner.retire_attempt(FIRST.incarnation, TURN), Ok(true));
    owner.finish(marker.ticket, Disposition::NoOp).unwrap();

    let mut old_slot = machine(FIRST);
    install_run(&mut old_slot);
    let old = old_slot
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    assert!(old_slot.fence(FIRST));
    let mut successor = machine(Identity {
        incarnation: FIRST.incarnation,
        slot: SlotId(2),
    });
    install_run(&mut successor);
    let current = successor
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    refusal(successor.complete_return(old, "old slot"), Refusal::Stale);
    assert_eq!(
        successor.complete_return(current, "successor").unwrap().seq,
        AdmitSeq(1)
    );
}

#[test]
fn pre_run_stop_coalesces_at_the_first_cutoff_and_never_claims_a_successor() {
    let mut owner = machine(FIRST);
    owner.install_attempt(FIRST.incarnation, TURN).unwrap();
    let prefix = owner.offer_row(FIRST.incarnation, "prefix").unwrap();
    let completion = Rc::from("first stop");
    let same_text = Rc::from("first stop");
    assert_eq!(completion, same_text);
    assert!(!Rc::ptr_eq(&completion, &same_text));
    let marker = admitted(owner.offer_stop(FIRST.incarnation, &completion).unwrap());
    let suffix = owner.offer_row(FIRST.incarnation, "suffix").unwrap();
    assert_eq!(marker.through, prefix.seq);
    let StopOffer::Coalesced {
        marker: coalesced,
        completion: joined,
    } = owner.offer_stop(FIRST.incarnation, &same_text).unwrap()
    else {
        panic!("expected queued Stop to coalesce")
    };
    assert_eq!(coalesced, marker);
    assert!(Rc::ptr_eq(&joined, &completion));
    assert_eq!(
        owner.begin_run(FIRST.incarnation, TURN),
        Err(Refusal::AdmissionClosed)
    );
    take(&mut owner, prefix);
    owner.finish(prefix, Disposition::NoOp).unwrap();
    take(&mut owner, marker.ticket);
    assert_eq!(owner.stop_target(marker), Ok(StopTarget::Preparing(TURN)));
    assert_eq!(owner.retire_attempt(FIRST.incarnation, TURN), Ok(true));
    owner.finish(marker.ticket, Disposition::NoOp).unwrap();
    take(&mut owner, suffix);
    owner.finish(suffix, Disposition::NoOp).unwrap();
    owner
        .install_attempt(FIRST.incarnation, TurnGen(2))
        .unwrap();
    owner.begin_run(FIRST.incarnation, TurnGen(2)).unwrap();
    let next = admitted(
        owner
            .offer_stop(FIRST.incarnation, &Rc::from("successor stop"))
            .unwrap(),
    );
    assert_eq!(next.target, Some(TurnGen(2)));
    assert!(!owner.attempt_admits(TurnGen(2)));
}

#[test]
fn overflow_keeps_its_prefix_and_hard_close_fences_it() {
    for hard_close in [false, true] {
        let mut owner = machine(FIRST);
        install_run(&mut owner);
        let frame = owner
            .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, LIMIT.bytes, "held")
            .unwrap();
        let rejected = refusal(
            owner.offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 0, "excess"),
            Refusal::DataFull,
        );
        assert!(matches!(
            rejected,
            Command::Remote {
                frame: "excess",
                ..
            }
        ));
        let failure = owner
            .fail_binding(FIRST.incarnation, EPOCH, "overload")
            .unwrap();
        refusal(
            owner.fail_binding(FIRST.incarnation, EPOCH, "repeated"),
            Refusal::Stale,
        );
        if hard_close {
            owner.close_binding(FIRST.incarnation, EPOCH).unwrap();
            owner
                .install_binding(FIRST.incarnation, BindingEpoch(2), NEW_LINK)
                .unwrap();
        }
        refusal(
            owner.offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 1, "late"),
            Refusal::Stale,
        );
        take(&mut owner, frame);
        assert_eq!(owner.remote.used(), LIMIT);
        assert_eq!(owner.may_apply(frame), Ok(!hard_close));
        let outcome = if hard_close {
            Disposition::Fenced
        } else {
            register_body(&mut owner, frame);
            Disposition::Committed
        };
        assert_eq!(
            owner.finish(frame, outcome).unwrap().proves_body(),
            !hard_close
        );
        assert_eq!(owner.remote.used(), Usage::default());
        assert!(matches!(
            take(&mut owner, failure),
            Command::Control {
                command: "overload",
                ..
            }
        ));
        owner
            .finish(
                failure,
                if hard_close {
                    Disposition::Fenced
                } else {
                    Disposition::NoOp
                },
            )
            .unwrap();
        assert!(
            owner.start_next().is_none(),
            "hard close must not queue a record"
        );
        assert!(!owner.binding_can_settle(EPOCH));
        assert_eq!(owner.binding_can_settle(BindingEpoch(2)), hard_close);
    }
}

#[test]
fn controls_hold_separate_capacity_and_terminal_reservation_lasts_through_return() {
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let permission = owner
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    let terminal = owner
        .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, LIMIT.bytes, "terminal")
        .unwrap();
    let decision = owner.complete_return(permission, "permission").unwrap();
    let definite = owner
        .offer_run_control(FIRST.incarnation, Control::CoreRunFailure(TURN), "definite")
        .unwrap();
    let lost = owner
        .offer_run_control(
            FIRST.incarnation,
            Control::LaunchSettled(TURN),
            "lost launch",
        )
        .unwrap();
    let failed = owner
        .fail_binding(FIRST.incarnation, EPOCH, "binding failure")
        .unwrap();
    let marker = admitted(
        owner
            .offer_stop(FIRST.incarnation, &Rc::from("stop"))
            .unwrap(),
    );
    take(&mut owner, terminal);
    register_body(&mut owner, terminal);
    let continuation = owner.defer_terminal(terminal, TURN).unwrap();
    assert_eq!(owner.defer_terminal(terminal, TURN), Err(Refusal::Stale));
    owner.finish(terminal, Disposition::Committed).unwrap();
    // The Q2 continuation carries the retiring attempt, not the lease being torn down.
    assert_eq!(continuation.0.control, Control::TerminalContinuation(TURN));
    let continuation = owner.complete_return(continuation, "retire").unwrap();
    take(&mut owner, decision);
    assert_eq!(owner.may_apply(decision), Ok(false));
    owner.finish(decision, Disposition::Fenced).unwrap();
    for ticket in [definite, lost] {
        take(&mut owner, ticket);
        owner.finish(ticket, Disposition::Fenced).unwrap();
    }
    take(&mut owner, failed);
    owner.finish(failed, Disposition::NoOp).unwrap();
    take(&mut owner, marker.ticket);
    assert_eq!(owner.stop_target(marker), Ok(StopTarget::Idle));
    owner.finish(marker.ticket, Disposition::NoOp).unwrap();
    assert_eq!(
        owner.install_attempt(FIRST.incarnation, TurnGen(2)),
        Err(Refusal::ControlOccupied)
    );
    take(&mut owner, continuation);
    assert_eq!(owner.may_apply(continuation), Ok(true));
    owner.finish(continuation, Disposition::NoOp).unwrap();
    assert_eq!(owner.retire_attempt(FIRST.incarnation, TURN), Ok(true));
    assert!(owner.can_retire(FIRST));
}

#[test]
fn registered_gap_survives_an_unknown_body_without_proving_it() {
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let frame = owner
        .offer_remote(
            FIRST.incarnation,
            EPOCH,
            OLD_LINK,
            LIMIT.bytes,
            "gap then body",
        )
        .unwrap();
    let suffix = owner.offer_row(FIRST.incarnation, "younger").unwrap();
    take(&mut owner, frame);
    owner.known_commit(frame, Effect::Gap).unwrap();
    assert_eq!(
        owner.finish(frame, Disposition::Committed),
        Err(TransitionError::WrongProgress)
    );
    owner.registered(frame, Effect::Gap).unwrap();
    assert_eq!(
        owner.known_commit(frame, Effect::Gap),
        Err(TransitionError::WrongProgress)
    );
    assert_eq!(
        owner.finish(frame, Disposition::Committed),
        Err(TransitionError::WrongProgress)
    );
    assert_eq!(owner.disposed(), AdmitSeq(0));
    let report = owner.finish(frame, Disposition::Unknown).unwrap();
    assert!(report.gap_registered);
    assert!(!report.proves_body());
    assert_eq!(owner.remote.used(), Usage::default());
    refusal(
        owner.offer_row(FIRST.incarnation, "after unknown"),
        Refusal::Fenced,
    );
    take(&mut owner, suffix);
    assert_eq!(owner.may_apply(suffix), Ok(false));
    assert!(
        !owner
            .finish(suffix, Disposition::Fenced)
            .unwrap()
            .proves_body()
    );
    assert!(owner.can_retire(FIRST));
}

#[test]
fn sealing_requires_an_explicit_producer_fence_and_return_disposition() {
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let return_credit = owner
        .reserve_permission(FIRST.incarnation, TURN, EPOCH)
        .unwrap();
    assert_eq!(owner.seal(FIRST.incarnation), Err(Refusal::ControlOccupied));
    assert_eq!(
        owner.revoke_returns(FIRST.incarnation).unwrap(),
        [Control::PermissionCompletion(TURN, EPOCH)]
    );
    assert_eq!(owner.seal(FIRST.incarnation), Err(Refusal::ControlOccupied));
    let producer = owner
        .offer_remote(
            FIRST.incarnation,
            EPOCH,
            OLD_LINK,
            LIMIT.bytes,
            "before shutdown",
        )
        .unwrap();
    let close = owner
        .seal_binding(FIRST.incarnation, EPOCH, "shutdown")
        .unwrap();
    refusal(
        owner.offer_remote(
            FIRST.incarnation,
            EPOCH,
            OLD_LINK,
            0,
            "after producer fence",
        ),
        Refusal::Stale,
    );
    let row = owner.offer_row(FIRST.incarnation, "admitted").unwrap();
    assert_eq!(owner.seal(FIRST.incarnation), Err(Refusal::ActiveAttempt));
    assert_eq!(owner.retire_attempt(FIRST.incarnation, TURN), Ok(true));
    owner.seal(FIRST.incarnation).unwrap();
    refusal(
        owner.offer_row(FIRST.incarnation, "too late"),
        Refusal::Sealed,
    );
    refusal(
        owner.complete_return(return_credit, "late"),
        Refusal::Sealed,
    );
    assert!(matches!(
        take(&mut owner, producer),
        Command::Remote {
            frame: "before shutdown",
            ..
        }
    ));
    register_body(&mut owner, producer);
    assert!(
        owner
            .finish(producer, Disposition::Committed)
            .unwrap()
            .proves_body()
    );
    take(&mut owner, close);
    owner.finish(close, Disposition::NoOp).unwrap();
    assert!(!owner.binding_can_settle(EPOCH));
    take(&mut owner, row);
    register_body(&mut owner, row);
    owner.finish(row, Disposition::Committed).unwrap();
    assert!(owner.can_retire(FIRST));
}

#[test]
fn chat_and_workspace_remote_credits_include_the_in_flight_frame() {
    let workspace = RemoteBudget::new(Usage { items: 2, bytes: 6 });
    let mut a = Machine::new(FIRST, RemoteBudget::new(LIMIT), workspace.clone());
    let mut b = Machine::new(SUCCESSOR, RemoteBudget::new(LIMIT), workspace.clone());
    install_run(&mut a);
    install_run(&mut b);
    let first = a
        .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 4, "four")
        .unwrap();
    take(&mut a, first);
    refusal(
        a.offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, 0, "chat's second"),
        Refusal::DataFull,
    );
    refusal(
        b.offer_remote(SUCCESSOR.incarnation, EPOCH, OLD_LINK, 3, "too large"),
        Refusal::DataFull,
    );
    assert_eq!(b.remote.used(), Usage::default());
    let other = b
        .offer_remote(SUCCESSOR.incarnation, EPOCH, OLD_LINK, 2, "two")
        .unwrap();
    assert_eq!(workspace.used(), Usage { items: 2, bytes: 6 });
    b.start_next().unwrap();
    b.finish(other, Disposition::PreCommitFailure).unwrap();
    assert_eq!(workspace.used(), LIMIT);
    a.finish(first, Disposition::NoOp).unwrap();
    assert_eq!(workspace.used(), Usage::default());
}

#[test]
fn stale_incarnation_cannot_mutate_a_slot_with_reused_turn_binding_and_link_ids() {
    let mut owner = machine(SUCCESSOR);
    let old = FIRST.incarnation;
    let current = SUCCESSOR.incarnation;
    assert_eq!(owner.install_attempt(old, TURN), Err(Refusal::Stale));
    assert_eq!(
        owner.install_binding(old, EPOCH, OLD_LINK),
        Err(Refusal::Stale)
    );
    owner.install_attempt(current, TURN).unwrap();
    owner.install_binding(current, EPOCH, OLD_LINK).unwrap();
    assert_eq!(owner.begin_run(old, TURN), Err(Refusal::Stale));
    assert_eq!(owner.retire_attempt(old, TURN), Err(Refusal::Stale));
    owner.begin_run(current, TURN).unwrap();
    assert_eq!(
        owner.replace_link(old, EPOCH, OLD_LINK, NEW_LINK),
        Err(Refusal::Stale)
    );
    refusal(
        owner.offer_run_control(old, Control::LaunchSettled(TURN), "old"),
        Refusal::Stale,
    );
    refusal(owner.fail_binding(old, EPOCH, "old fail"), Refusal::Stale);
    refusal(owner.seal_binding(old, EPOCH, "old seal"), Refusal::Stale);
    assert_eq!(owner.close_binding(old, EPOCH), Err(Refusal::Stale));
    assert_eq!(owner.seal(old), Err(Refusal::Stale));
    assert_eq!(owner.revoke_returns(old), Err(Refusal::Stale));
    assert_eq!(
        owner.offer_stop(old, &Rc::from("old stop")).unwrap_err(),
        Refusal::Stale
    );
    assert!(owner.run_is_live(TURN));
    assert_eq!(
        owner
            .offer_remote(current, EPOCH, OLD_LINK, 1, "current")
            .unwrap()
            .seq,
        AdmitSeq(1)
    );
}
