use super::*;
use std::fmt::Debug;

fn cases<T: Debug>(name: &str, inputs: impl IntoIterator<Item = T>, run: impl Fn(T)) {
    let replay = std::env::var("GARCON_OWNER_CASE").ok();
    let mut count = 0;
    for (index, input) in inputs.into_iter().enumerate() {
        if let Some(ref replay) = replay {
            assert_eq!(replay.split_once(':').map(|(suite, _)| suite), Some(name));
            if *replay != format!("{name}:{index}") {
                continue;
            }
        }
        let description = format!("{input:?}");
        let result = catch_unwind(AssertUnwindSafe(|| run(input)));
        assert!(
            result.is_ok(),
            "Failed {description}. Replay: GARCON_OWNER_CASE={name}:{index} cargo test -p garcon-execution {name} -- --nocapture"
        );
        count += 1;
    }
    assert!(count > 0, "no matching schedule");
    println!("{name}: {count} schedules");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Evidence {
    None,
    Known,
    Registered,
}

#[test]
fn bounded_failure_orders() {
    use Disposition::*;
    use Evidence::{Known, None, Registered};

    let progress = [
        (None, None),
        (Known, None),
        (Registered, None),
        (None, Known),
        (None, Registered),
        (Registered, Known),
        (Registered, Registered),
    ];
    let mut schedules = Vec::new();
    for (gap, body) in progress {
        for fenced in [false, true] {
            for queued_stop in [false, true] {
                for disposition in [NoOp, PreCommitFailure, Fenced, Committed, Unknown] {
                    schedules.push((gap, body, fenced, queued_stop, disposition));
                }
            }
        }
    }
    cases(
        "bounded_failure_orders",
        schedules,
        |(gap, body, fenced, queued_stop, requested)| {
            let mut owner = machine(FIRST);
            install_run(&mut owner);
            let frame = owner
                .offer_remote(FIRST.incarnation, EPOCH, OLD_LINK, LIMIT.bytes, "frame")
                .unwrap();
            let stop = queued_stop.then(|| {
                admitted(
                    owner
                        .offer_stop(FIRST.incarnation, &Rc::from("stop"))
                        .unwrap(),
                )
            });
            take(&mut owner, frame);
            for (effect, evidence) in [(Effect::Gap, gap), (Effect::Body, body)] {
                if matches!(evidence, Known | Registered) {
                    owner.known_commit(frame, effect).unwrap();
                }
                if evidence == Registered {
                    owner.registered(frame, effect).unwrap();
                }
            }
            if fenced {
                assert!(owner.fence(FIRST));
            }
            let before_body = gap != Known && body == None;
            let allowed = match requested {
                Unknown => true,
                Committed => body == Registered,
                NoOp | PreCommitFailure => !fenced && before_body,
                Fenced => fenced && before_body,
            };

            assert_eq!(owner.disposed(), AdmitSeq(0));
            assert_eq!(owner.remote.used(), LIMIT);
            assert_eq!(owner.workspace_remote.used(), LIMIT);
            let result = owner.finish(frame, requested);
            let disposition = if allowed {
                assert_eq!(
                    result.unwrap(),
                    Settlement {
                        gap_registered: gap == Registered,
                        disposition: requested
                    }
                );
                requested
            } else {
                assert_eq!(result, Err(TransitionError::WrongProgress));
                assert_eq!(owner.remote.used(), LIMIT);
                assert_eq!(owner.disposed(), AdmitSeq(0));
                assert_eq!(
                    owner.finish(frame, Unknown).unwrap(),
                    Settlement {
                        gap_registered: gap == Registered,
                        disposition: Unknown,
                    }
                );
                Unknown
            };
            let is_fenced = fenced || disposition == Unknown;
            let report = Settlement {
                gap_registered: gap == Registered,
                disposition,
            };
            assert_eq!(
                report.proves_body(),
                disposition == Committed || disposition == NoOp
            );
            assert_eq!(owner.disposed(), frame.seq);
            assert_eq!(owner.remote.used(), Usage::default());
            assert_eq!(owner.workspace_remote.used(), Usage::default());
            assert_eq!(
                owner.binding_can_settle(EPOCH),
                !is_fenced && disposition != PreCommitFailure
            );

            if is_fenced {
                refusal(
                    owner.offer_row(FIRST.incarnation, "cannot reopen"),
                    Refusal::Fenced,
                );
                assert_eq!(
                    owner
                        .offer_stop(FIRST.incarnation, &Rc::from("cannot coalesce"))
                        .unwrap_err(),
                    Refusal::Fenced
                );
            }
            if let Some(stop) = stop {
                assert!(
                    matches!(take(&mut owner, stop.ticket), Command::Stop { completion, .. } if completion.as_ref() == "stop")
                );
                assert_eq!(
                    owner.stop_target(stop),
                    if is_fenced {
                        Err(TransitionError::Fenced)
                    } else {
                        Ok(StopTarget::Running(TURN))
                    }
                );
                let after = owner
                    .finish(stop.ticket, if is_fenced { Fenced } else { NoOp })
                    .unwrap();
                assert_eq!(after.proves_body(), !is_fenced);
                assert_eq!(owner.disposed(), stop.ticket.seq);
            }
            if is_fenced {
                assert_eq!(owner.idle_decision(FIRST), IdleDecision::Retire);
            }
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum OfferKind {
    RunControl,
    Stop,
    Return,
}

#[derive(Clone, Copy, Debug)]
enum LateFrame {
    Rows,
    Session,
    Permission,
    RunEnded,
    Notice,
}

#[test]
fn bounded_control_orders() {
    use OfferKind::*;

    let permutations = [
        [RunControl, Stop, Return],
        [RunControl, Return, Stop],
        [Stop, RunControl, Return],
        [Stop, Return, RunControl],
        [Return, RunControl, Stop],
        [Return, Stop, RunControl],
    ];
    let mut schedules = Vec::new();
    for actions in permutations {
        for run_control in [
            Control::LaunchSettled(TURN),
            Control::CoreRunFailure(TURN),
            Control::Started(TURN),
            Control::Steerable(TURN),
        ] {
            for frame in [
                LateFrame::Rows,
                LateFrame::Session,
                LateFrame::Permission,
                LateFrame::RunEnded,
                LateFrame::Notice,
            ] {
                for during_stop in [false, true] {
                    schedules.push((actions, run_control, frame, during_stop));
                }
            }
        }
    }
    cases(
        "bounded_control_orders",
        schedules,
        |(actions, run_control, frame, during_stop)| {
            let mut owner = machine(FIRST);
            install_run(&mut owner);
            let mut permission = Some(
                owner
                    .reserve_permission(FIRST.incarnation, TURN, EPOCH)
                    .unwrap(),
            );
            let mut order = Vec::new();
            let mut marker = None;
            let completion = Rc::from("first");
            let other = Rc::from("second");
            for action in actions {
                let ticket = match action {
                    RunControl => {
                        let offer =
                            owner.offer_run_control(FIRST.incarnation, run_control, "run control");
                        if marker.is_some() {
                            refusal(offer, Refusal::AdmissionClosed);
                            continue;
                        }
                        offer.unwrap()
                    }
                    Return => {
                        let offer =
                            owner.complete_return(permission.take().unwrap(), "permission return");
                        if marker.is_some() {
                            refusal(offer, Refusal::Stale);
                            assert!(owner.controls.waiting.is_empty());
                            continue;
                        }
                        offer.unwrap()
                    }
                    Stop => {
                        let stop =
                            admitted(owner.offer_stop(FIRST.incarnation, &completion).unwrap());
                        assert_eq!(stop.through, AdmitSeq(order.len() as u64));
                        assert_eq!(stop.target, Some(TURN));
                        assert!(!owner.attempt_admits(TURN));
                        marker = Some(stop);
                        stop.ticket
                    }
                };
                assert_eq!(ticket.seq, AdmitSeq(order.len() as u64 + 1));
                order.push((action, ticket));
                assert_eq!(owner.disposed(), AdmitSeq(0));
            }
            let marker = marker.unwrap();
            let late = owner
                .offer_remote(
                    FIRST.incarnation,
                    EPOCH,
                    OLD_LINK,
                    LIMIT.bytes,
                    "late provider frame",
                )
                .unwrap();
            assert_eq!(late.seq, AdmitSeq(order.len() as u64 + 1));
            if !during_stop {
                let StopOffer::Coalesced {
                    marker: seen,
                    completion: shared,
                } = owner.offer_stop(FIRST.incarnation, &other).unwrap()
                else {
                    panic!("the queued marker must coalesce")
                };
                assert_eq!(seen, marker);
                assert!(Rc::ptr_eq(&shared, &completion));
            }
            let mut next_stop = None;
            for (action, ticket) in order {
                let command = take(&mut owner, ticket);
                assert_eq!(owner.may_apply(ticket), Ok(true));
                if matches!(action, Stop) {
                    assert!(
                        matches!(command, Command::Stop { completion: shared, .. } if Rc::ptr_eq(&shared, &completion))
                    );
                    assert_eq!(owner.stop_target(marker), Ok(StopTarget::Running(TURN)));
                    if during_stop {
                        let next = admitted(owner.offer_stop(FIRST.incarnation, &other).unwrap());
                        assert_eq!(next.through, late.seq);
                        next_stop = Some(next);
                    }
                    register_body(&mut owner, ticket);
                    assert!(owner.terminal_committed(ticket, TURN).unwrap());
                    owner.finish(ticket, Disposition::Committed).unwrap();
                } else {
                    assert!(matches!(command, Command::Control { .. }));
                    owner.finish(ticket, Disposition::NoOp).unwrap();
                }
                assert_eq!(owner.disposed(), ticket.seq);
            }
            assert!(matches!(
                take(&mut owner, late),
                Command::Remote {
                    frame: "late provider frame",
                    ..
                }
            ));
            assert_eq!(owner.may_apply(late), Ok(true));
            assert!(!owner.run_is_live(TURN));
            let disposition = match frame {
                LateFrame::Rows | LateFrame::Session | LateFrame::Permission => {
                    register_body(&mut owner, late);
                    Disposition::Committed
                }
                LateFrame::RunEnded | LateFrame::Notice => Disposition::NoOp,
            };
            assert!(owner.finish(late, disposition).unwrap().proves_body());
            assert_eq!(owner.disposed(), late.seq);
            if let Some(next) = next_stop {
                assert!(
                    matches!(take(&mut owner, next.ticket), Command::Stop { completion: shared, .. } if Rc::ptr_eq(&shared, &other))
                );
                assert_eq!(owner.stop_target(next), Ok(StopTarget::Idle));
                owner.finish(next.ticket, Disposition::NoOp).unwrap();
            }
            let idle = admitted(
                owner
                    .offer_stop(FIRST.incarnation, &Rc::from("idle"))
                    .unwrap(),
            );
            assert_eq!(idle.target, None);
            take(&mut owner, idle.ticket);
            assert_eq!(owner.stop_target(idle), Ok(StopTarget::Idle));
            owner.finish(idle.ticket, Disposition::NoOp).unwrap();
            assert_eq!(owner.remote.used(), Usage::default());
        },
    );
}

#[test]
fn bounded_binding_close_orders() {
    let mut schedules = Vec::new();
    for already_taken in [false, true] {
        for overflow in [false, true] {
            for hard_fence in [false, true] {
                for final_seal in [false, true] {
                    schedules.push((already_taken, overflow, hard_fence, final_seal));
                }
            }
        }
    }
    cases(
        "bounded_binding_close_orders",
        schedules,
        |(already_taken, overflow, hard_fence, final_seal)| {
            let mut owner = machine(FIRST);
            install_run(&mut owner);
            let inc = FIRST.incarnation;
            let frame = owner
                .offer_remote(inc, EPOCH, OLD_LINK, LIMIT.bytes, "before close")
                .unwrap();
            if already_taken {
                take(&mut owner, frame);
            }
            let failure = overflow.then(|| {
                let refused = refusal(
                    owner.offer_remote(inc, EPOCH, OLD_LINK, 0, "overflow"),
                    Refusal::DataFull,
                );
                assert!(matches!(
                    refused,
                    Command::Remote {
                        frame: "overflow",
                        ..
                    }
                ));
                let failure = owner.fail_binding(inc, EPOCH, "binding failure").unwrap();
                assert_eq!(failure.seq, AdmitSeq(2));
                failure
            });
            let soft = owner.seal_binding(inc, EPOCH, "shutdown close").unwrap();
            assert_eq!(soft.seq, AdmitSeq(if overflow { 3 } else { 2 }));
            if final_seal {
                assert_eq!(owner.seal(inc), Err(Refusal::ActiveAttempt));
                assert_eq!(owner.retire_attempt(inc, TURN), Ok(true));
                owner.seal(inc).unwrap();
            }
            if hard_fence {
                owner.close_binding(inc, EPOCH).unwrap();
            }
            refusal(
                owner.offer_remote(inc, EPOCH, OLD_LINK, 0, "after close"),
                if final_seal {
                    Refusal::Sealed
                } else {
                    Refusal::Stale
                },
            );
            if !already_taken {
                take(&mut owner, frame);
            }
            assert_eq!(owner.remote.used(), LIMIT);
            assert_eq!(owner.may_apply(frame), Ok(!hard_fence));
            let outcome = if hard_fence {
                Disposition::Fenced
            } else {
                register_body(&mut owner, frame);
                Disposition::Committed
            };
            assert_eq!(
                owner.finish(frame, outcome).unwrap().proves_body(),
                !hard_fence
            );
            assert_eq!(owner.remote.used(), Usage::default());
            if let Some(failure) = failure {
                assert!(matches!(
                    take(&mut owner, failure),
                    Command::Control {
                        command: "binding failure",
                        ..
                    }
                ));
                owner
                    .finish(
                        failure,
                        if hard_fence {
                            Disposition::Fenced
                        } else {
                            Disposition::NoOp
                        },
                    )
                    .unwrap();
            }
            assert!(matches!(
                take(&mut owner, soft),
                Command::Control {
                    command: "shutdown close",
                    ..
                }
            ));
            owner
                .finish(
                    soft,
                    if overflow || hard_fence {
                        Disposition::Fenced
                    } else {
                        Disposition::NoOp
                    },
                )
                .unwrap();
            assert_eq!(owner.disposed(), soft.seq);
            assert!(owner.start_next().is_none());
            assert!(!owner.binding_can_settle(EPOCH));
        },
    );
}

#[test]
fn bounded_terminal_return_orders() {
    cases(
        "bounded_terminal_return_orders",
        [(false, false), (false, true), (true, false), (true, true)],
        |(return_first, revoke)| {
            let mut owner = machine(FIRST);
            install_run(&mut owner);
            let inc = FIRST.incarnation;
            let frame = owner
                .offer_remote(inc, EPOCH, OLD_LINK, 0, "terminal")
                .unwrap();
            take(&mut owner, frame);
            register_body(&mut owner, frame);
            let pending = owner.defer_terminal(frame, TURN).unwrap();
            owner.finish(frame, Disposition::Committed).unwrap();
            if revoke {
                assert_eq!(
                    owner.revoke_returns(inc).unwrap(),
                    [Control::TerminalContinuation(TURN)]
                );
            }
            let mut pending = Some(pending);
            let mut return_order = |machine: &mut Machine| {
                let offered = machine.complete_return(pending.take().unwrap(), "return");
                if revoke {
                    refusal(offered, Refusal::Stale);
                    None
                } else {
                    Some(offered.unwrap())
                }
            };
            let before_stop = if return_first {
                return_order(&mut owner)
            } else {
                None
            };
            let marker = admitted(owner.offer_stop(inc, &Rc::from("idle")).unwrap());
            assert_eq!(marker.target, None);
            assert_eq!(marker.through, before_stop.unwrap_or(frame).seq);
            let after_stop = if return_first {
                None
            } else {
                return_order(&mut owner)
            };

            let finish_return = |owner: &mut Machine, ticket| {
                assert!(matches!(
                    take(owner, ticket),
                    Command::Control {
                        control: Control::TerminalContinuation(TURN),
                        command: "return",
                    }
                ));
                owner.finish(ticket, Disposition::NoOp).unwrap();
                assert_eq!(owner.retire_attempt(inc, TURN), Ok(true));
            };
            if let Some(ticket) = before_stop {
                finish_return(&mut owner, ticket);
            }
            take(&mut owner, marker.ticket);
            assert_eq!(owner.stop_target(marker), Ok(StopTarget::Idle));
            owner.finish(marker.ticket, Disposition::NoOp).unwrap();
            if let Some(ticket) = after_stop {
                finish_return(&mut owner, ticket);
            }
            assert!(owner.start_next().is_none());
            assert!(owner.controls.waiting.is_empty());
        },
    );
}

#[test]
fn bounded_final_seal_orders() {
    cases(
        "bounded_final_seal_orders",
        [false, true].into_iter().flat_map(|running| {
            [false, true].into_iter().flat_map(move |drain_first| {
                [false, true].map(move |queued_stop| (running, drain_first, queued_stop))
            })
        }),
        |(running, drain_first, queued_stop)| {
            let inc = FIRST.incarnation;
            let mut owner = machine(FIRST);
            owner.install_attempt(inc, TURN).unwrap();
            if running {
                owner.begin_run(inc, TURN).unwrap();
            }
            owner.install_binding(inc, EPOCH, OLD_LINK).unwrap();
            let frame = owner
                .offer_remote(inc, EPOCH, OLD_LINK, 4, "admitted")
                .unwrap();
            let close = owner.seal_binding(inc, EPOCH, "shutdown").unwrap();
            let drain = |owner: &mut Machine| {
                take(owner, frame);
                register_body(owner, frame);
                assert!(
                    owner
                        .finish(frame, Disposition::Committed)
                        .unwrap()
                        .proves_body()
                );
                take(owner, close);
                owner.finish(close, Disposition::NoOp).unwrap();
            };
            if drain_first {
                drain(&mut owner);
                assert_eq!(owner.idle_decision(FIRST), IdleDecision::Park);
            }
            let completion = Rc::from("shutdown stop");
            let stop = queued_stop.then(|| admitted(owner.offer_stop(inc, &completion).unwrap()));
            assert_eq!(owner.seal(inc), Err(Refusal::ActiveAttempt));
            assert_eq!(owner.retire_attempt(inc, TURN), Ok(true));
            owner.seal(inc).unwrap();
            if !drain_first {
                drain(&mut owner);
            }
            if let Some(stop) = stop {
                assert!(
                    matches!(take(&mut owner, stop.ticket), Command::Stop { completion: payload, .. } if Rc::ptr_eq(&payload, &completion))
                );
                assert_eq!(owner.stop_target(stop), Ok(StopTarget::Idle));
                assert_eq!(
                    owner
                        .finish(stop.ticket, Disposition::NoOp)
                        .unwrap()
                        .disposition,
                    Disposition::NoOp
                );
            }
            assert_eq!(owner.idle_decision(FIRST), IdleDecision::Retire);
            assert_eq!(owner.workspace_remote.used(), Usage::default());
        },
    );
}

#[test]
fn bounded_precommit_prefix_orders() {
    cases(
        "bounded_precommit_prefix_orders",
        [(false, false), (true, false), (true, true)],
        |(remote_failure, preceding_gap)| {
            let limit = Usage { items: 2, bytes: 8 };
            let mut owner = Machine::new(FIRST, RemoteBudget::new(limit), RemoteBudget::new(limit));
            let inc = FIRST.incarnation;
            install_run(&mut owner);
            let failed = if remote_failure {
                owner.offer_remote(inc, EPOCH, OLD_LINK, 4, "N").unwrap()
            } else {
                owner.offer_row(inc, "CLI row").unwrap()
            };
            let following = owner.offer_remote(inc, EPOCH, OLD_LINK, 4, "N+1").unwrap();
            take(&mut owner, failed);
            if preceding_gap {
                owner.known_commit(failed, Effect::Gap).unwrap();
                owner.registered(failed, Effect::Gap).unwrap();
            }
            let result = owner.finish(failed, Disposition::PreCommitFailure).unwrap();
            assert!(!result.proves_body());
            assert_eq!(result.gap_registered, preceding_gap);
            assert_eq!(owner.disposed(), failed.seq);
            let successor = BindingEpoch(2);
            if remote_failure {
                refusal(
                    owner.offer_remote(inc, EPOCH, OLD_LINK, 0, "later old"),
                    Refusal::Stale,
                );
                owner.install_binding(inc, successor, NEW_LINK).unwrap();
            }
            take(&mut owner, following);
            if remote_failure {
                assert_eq!(owner.may_apply(following), Ok(false));
                assert!(
                    !owner
                        .finish(following, Disposition::Fenced)
                        .unwrap()
                        .proves_body()
                );
                assert!(owner.binding_can_settle(successor));
            } else {
                assert_eq!(owner.may_apply(following), Ok(true));
                register_body(&mut owner, following);
                assert!(
                    owner
                        .finish(following, Disposition::Committed)
                        .unwrap()
                        .proves_body()
                );
            }
            assert_eq!(owner.remote.used(), Usage::default());
        },
    );
}

#[test]
fn queued_controls_cannot_block_their_successors_by_family() {
    let inc = FIRST.incarnation;
    let mut owner = machine(FIRST);
    install_run(&mut owner);
    let old_failure = owner.fail_binding(inc, EPOCH, "old binding").unwrap();
    let old_launch = owner
        .offer_run_control(inc, Control::LaunchSettled(TURN), "old launch")
        .unwrap();
    let permission = owner.reserve_permission(inc, TURN, EPOCH).unwrap();
    owner.close_binding(inc, EPOCH).unwrap();
    assert!(!owner.release_reservation(permission));
    assert_eq!(owner.retire_attempt(inc, TURN), Ok(true));
    let binding = BindingEpoch(2);
    let turn = TurnGen(2);
    owner.install_binding(inc, binding, NEW_LINK).unwrap();
    owner.install_attempt(inc, turn).unwrap();
    owner.begin_run(inc, turn).unwrap();
    let new_failure = owner.fail_binding(inc, binding, "new binding").unwrap();
    let new_launch = owner
        .offer_run_control(inc, Control::LaunchSettled(turn), "new launch")
        .unwrap();
    assert_eq!(
        new_failure.seq,
        AdmitSeq(3),
        "hard close did not consume an admission"
    );
    for ticket in [old_failure, old_launch] {
        take(&mut owner, ticket);
        assert_eq!(owner.may_apply(ticket), Ok(false));
        owner.finish(ticket, Disposition::Fenced).unwrap();
    }
    assert!(owner.binding_can_settle(binding));
    for ticket in [new_failure, new_launch] {
        take(&mut owner, ticket);
        assert_eq!(owner.may_apply(ticket), Ok(true));
        owner.finish(ticket, Disposition::NoOp).unwrap();
    }
}
