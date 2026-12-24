use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use garcon_agents_common::shared::idle_session_purger::{
    DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, IdleSessionPurger,
    purge_idle_sessions,
};
use garcon_base::{
    log::AgentLogger,
    panic_containment::{contain_sync, defer, test_fault},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use serde_json::json;
use tokio::{
    task::{JoinHandle, spawn_local},
    time::{Instant, MissedTickBehavior, interval_at},
};

use super::{
    endpoint_coordinator::OpenCodeEndpointCoordinator,
    request_control::deadline_delay,
    turn_events::{OpenCodeSession, SessionStatus},
};
use crate::logging::{log_contained, log_fields};

const DEFAULT_RETIREMENT_DELAY: Duration = Duration::from_secs(30);
const DEFAULT_RETIREMENT_CHECK_INTERVAL: Duration = Duration::from_secs(5);

pub trait OpenCodeIdleLifecycleHost {
    fn sessions(&self) -> Vec<(String, OpenCodeSession)>;
    fn purge_session(&self, id: String);
    fn has_instance(&self) -> bool;
    fn has_startup(&self) -> bool;
    fn routes_idle(&self) -> bool;
    fn decisions_idle(&self) -> bool;
    fn has_pending_work(&self) -> bool;
    fn has_overdue_permission_write(&self) -> bool;
    fn is_shutting_down(&self) -> bool;
    fn invalidate_models(&self);
    fn close_instance(&self);
}

pub struct OpenCodeIdleLifecycleOptions {
    pub logger: Rc<dyn AgentLogger>,
    pub host: Weak<dyn OpenCodeIdleLifecycleHost>,
    pub endpoint: Rc<OpenCodeEndpointCoordinator>,
    pub clock: Rc<dyn Clock>,
    pub retirement_delay: Option<Duration>,
    pub retirement_check_interval: Option<Duration>,
}

pub struct OpenCodeIdleLifecycle {
    options: OpenCodeIdleLifecycleOptions,
    session_purger: IdleSessionPurger,
    retirement_timer: RefCell<Option<JoinHandle<()>>>,
    retirement_check: Cell<bool>,
    last_endpoint_activity_at: Cell<i64>,
}

impl OpenCodeIdleLifecycle {
    pub fn new(options: OpenCodeIdleLifecycleOptions) -> Rc<Self> {
        Rc::new(Self {
            last_endpoint_activity_at: Cell::new(options.clock.now_ms()),
            options,
            session_purger: IdleSessionPurger::default(),
            retirement_timer: RefCell::default(),
            retirement_check: Cell::new(false),
        })
    }

    pub fn record_activity(&self) {
        self.last_endpoint_activity_at
            .set(self.options.clock.now_ms());
    }

    pub fn close_instance_if_idle(&self) -> bool {
        let Some(host) = self.options.host.upgrade() else {
            return false;
        };
        let has_running_session = host
            .sessions()
            .into_iter()
            .any(|(_, session)| session.borrow().status == SessionStatus::Running);
        if has_running_session || host.has_pending_work() || !self.options.endpoint.idle() {
            return false;
        }
        host.close_instance();
        true
    }

    pub fn start(self: &Rc<Self>) {
        self.session_purger
            .start(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, {
                let weak = Rc::downgrade(self);
                move || {
                    if let Some(lifecycle) = weak.upgrade() {
                        lifecycle.purge_idle_sessions();
                    }
                }
            });
        if self.retirement_timer.borrow().is_some() {
            return;
        }
        let period = deadline_delay(
            self.options
                .retirement_check_interval
                .unwrap_or(DEFAULT_RETIREMENT_CHECK_INTERVAL),
        );
        let mut timer = interval_at(Instant::now() + period, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let weak = Rc::downgrade(self);
        self.retirement_timer.replace(Some(spawn_local(async move {
            loop {
                timer.tick().await;
                let Some(lifecycle) = weak.upgrade() else {
                    break;
                };
                lifecycle.spawn_retirement_check();
            }
        })));
    }

    fn spawn_retirement_check(self: Rc<Self>) {
        if self.retirement_check.replace(true) {
            return;
        }
        let check = defer({
            let lifecycle = self.clone();
            move || lifecycle.retirement_check.set(false)
        });
        spawn_local(async move {
            let _check = check;
            let retired = self.retire_instance().await;
            test_fault::maybe_panic("opencode.idle_retirement.settled");
            if let Err(error) = retired {
                let message = "OpenCode idle retirement check failed";
                let fields = log_fields([("error", json!(error.to_string()))]);
                log_contained(self.options.logger.as_ref(), message, || {
                    self.options.logger.error(message, Some(&fields));
                });
            }
        });
    }

    pub fn stop(&self) {
        self.session_purger.stop();
        if let Some(timer) = self.retirement_timer.take() {
            timer.abort();
        }
    }

    fn purge_idle_sessions(&self) {
        let Some(host) = self.options.host.upgrade() else {
            return;
        };
        purge_idle_sessions(
            host.sessions(),
            |session| {
                let session = session.borrow();
                session.status == SessionStatus::Running
                    || session.provider_work_requires_quiescence
                    || session.pending_steering_revert_message_id.is_some()
            },
            |session| session.borrow().last_activity_at as i64,
            |id, _| host.purge_session(id),
            self.options.clock.now_ms(),
            DEFAULT_IDLE_SESSION_MAX_AGE_MS,
        );
    }

    async fn retire_instance(self: &Rc<Self>) -> ExecutorResult<bool> {
        self.options
            .endpoint
            .run_transition({
                let lifecycle = self.clone();
                move || async move {
                    let retired =
                        contain_sync("opencode.idle_retirement", || lifecycle.retire_if_idle());
                    Ok(retired.unwrap_or_else(|report| {
                        report.log_agent(
                            lifecycle.options.logger.as_ref(),
                            "OpenCode idle retirement check panicked",
                            &[],
                        );
                        false
                    }))
                }
            })
            .await
    }

    fn retire_if_idle(&self) -> bool {
        test_fault::maybe_panic("opencode.idle_retirement");
        let Some(host) = self.options.host.upgrade() else {
            return false;
        };
        let options = &self.options;
        let since_activity = Duration::from_millis(
            u64::try_from(
                options
                    .clock
                    .now_ms()
                    .saturating_sub(self.last_endpoint_activity_at.get()),
            )
            .unwrap_or(0),
        );
        if host.is_shutting_down()
            || (since_activity < options.retirement_delay.unwrap_or(DEFAULT_RETIREMENT_DELAY)
                && !host.has_overdue_permission_write())
            || !self.can_retire_instance(host.as_ref(), 0)
        {
            return false;
        }
        host.invalidate_models();
        options
            .logger
            .info("Retiring idle OpenCode server process", None);
        host.close_instance();
        true
    }

    pub fn can_retire_instance(
        &self,
        host: &dyn OpenCodeIdleLifecycleHost,
        admissions: usize,
    ) -> bool {
        if !host.has_instance()
            || host.has_startup()
            || !self.options.endpoint.idle_except(admissions)
            || !host.routes_idle()
            || !host.decisions_idle()
            || host.has_pending_work()
        {
            return false;
        }
        host.sessions().into_iter().all(|(_, session)| {
            let session = session.borrow();
            session.status != SessionStatus::Running
                && session.aborting != Some(true)
                && session.active_steering_deliveries == 0
                && session.deferred_terminal.is_none()
        })
    }
}

impl Drop for OpenCodeIdleLifecycle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use garcon_js::ManualClock;
    use tokio::task::LocalSet;

    use super::*;
    use crate::endpoint_coordinator::OpenCodeEndpointCoordinatorOptions;
    use crate::errors::error;
    use garcon_test_doubles::RecordingLogger;
    #[derive(Default)]
    struct Host {
        decision_pending: Cell<bool>,
        outcomes: RefCell<Vec<&'static str>>,
    }

    impl OpenCodeIdleLifecycleHost for Host {
        fn sessions(&self) -> Vec<(String, OpenCodeSession)> {
            Vec::new()
        }
        fn purge_session(&self, _: String) {}
        fn has_instance(&self) -> bool {
            true
        }
        fn has_startup(&self) -> bool {
            false
        }
        fn routes_idle(&self) -> bool {
            true
        }
        fn decisions_idle(&self) -> bool {
            !self.decision_pending.get()
        }
        fn has_overdue_permission_write(&self) -> bool {
            false
        }
        fn has_pending_work(&self) -> bool {
            false
        }
        fn is_shutting_down(&self) -> bool {
            false
        }
        fn invalidate_models(&self) {
            self.outcomes.borrow_mut().push("invalidate");
        }
        fn close_instance(&self) {
            self.outcomes.borrow_mut().push("close");
        }
    }

    fn endpoint(logger: Rc<RecordingLogger>) -> Rc<OpenCodeEndpointCoordinator> {
        OpenCodeEndpointCoordinator::new(OpenCodeEndpointCoordinatorOptions {
            assert_available: Rc::new(|| Box::pin(std::future::ready(Ok(())))),
            ensure_unlocked: Rc::new(|_| {
                Box::pin(async { Err(error("Error", "Unexpected provider startup")) })
            }),
            logger,
            on_activity: Rc::new(|| {}),
        })
    }

    fn lifecycle(
        host: &Rc<Host>,
        endpoint: Rc<OpenCodeEndpointCoordinator>,
        clock: Rc<ManualClock>,
    ) -> Rc<OpenCodeIdleLifecycle> {
        OpenCodeIdleLifecycle::new(OpenCodeIdleLifecycleOptions {
            logger: Rc::new(RecordingLogger::default()),
            host: Rc::downgrade(host) as Weak<dyn OpenCodeIdleLifecycleHost>,
            endpoint,
            clock,
            retirement_delay: Some(Duration::from_millis(30)),
            retirement_check_interval: Some(Duration::from_millis(5)),
        })
    }

    #[tokio::test(start_paused = true)]
    async fn retirement_waits_for_activity_and_all_owners_on_the_transition_queue() {
        LocalSet::new()
            .run_until(async {
                let endpoint = endpoint(Rc::new(RecordingLogger::default()));
                let host = Rc::new(Host {
                    decision_pending: Cell::new(true),
                    ..Host::default()
                });
                let clock = Rc::new(ManualClock::new(0));
                let lifecycle = lifecycle(&host, endpoint.clone(), clock.clone());
                clock.set(30);
                assert!(
                    !lifecycle
                        .retire_instance()
                        .await
                        .expect("pending decision retains instance")
                );
                host.decision_pending.set(false);
                endpoint.request_started();
                assert!(
                    !lifecycle
                        .retire_instance()
                        .await
                        .expect("active lease retains instance")
                );
                endpoint.request_finished();
                lifecycle.record_activity();
                clock.set(59);
                assert!(
                    !lifecycle
                        .retire_instance()
                        .await
                        .expect("recent activity retains instance")
                );
                clock.set(60);
                assert!(
                    lifecycle
                        .retire_instance()
                        .await
                        .expect("retired idle instance")
                );
                assert_eq!(*host.outcomes.borrow(), ["invalidate", "close"]);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_instance_retires_after_the_clock_crosses_its_whole_range() {
        LocalSet::new()
            .run_until(async {
                let host = Rc::new(Host::default());
                let clock = Rc::new(ManualClock::new(i64::MIN));
                let lifecycle = lifecycle(
                    &host,
                    endpoint(Rc::new(RecordingLogger::default())),
                    clock.clone(),
                );
                clock.set(i64::MAX);
                assert!(
                    lifecycle
                        .retire_instance()
                        .await
                        .expect("the retirement check settles")
                );
                assert_eq!(*host.outcomes.borrow(), ["invalidate", "close"]);
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_lifecycle_whose_host_is_gone_retires_nothing() {
        LocalSet::new()
            .run_until(async {
                let host = Rc::new(Host::default());
                let clock = Rc::new(ManualClock::new(0));
                let lifecycle = lifecycle(
                    &host,
                    endpoint(Rc::new(RecordingLogger::default())),
                    clock.clone(),
                );
                drop(host);
                clock.set(60);
                assert!(
                    !lifecycle
                        .retire_instance()
                        .await
                        .expect("a check without a host settles")
                );
                assert!(!lifecycle.close_instance_if_idle());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_retirement_check_dropped_before_its_first_poll_releases_the_check() {
        let host = Rc::new(Host::default());
        let lifecycle = lifecycle(
            &host,
            endpoint(Rc::new(RecordingLogger::default())),
            Rc::new(ManualClock::new(0)),
        );
        let local = LocalSet::new();
        local
            .run_until(async { lifecycle.clone().spawn_retirement_check() })
            .await;
        assert!(lifecycle.retirement_check.get(), "the check is claimed");
        drop(local);
        assert!(!lifecycle.retirement_check.get());
    }
}
