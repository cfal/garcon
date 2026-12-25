use std::{cell::RefCell, rc::Rc, time::Duration};

use futures::future::LocalBoxFuture;
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_interface::producer::AgentFinalResponse;
use indexmap::IndexMap;
use tokio::sync::{Mutex, Notify};

use crate::app_server::{
    client::CodexAppServerClient,
    operation_routes::CodexOperation,
    request_builders::CodexConfirmedThreadSettings,
    runtime_session_state::{
        CodexTurnRoutes, DisplacedOperations, FinishSessionOptions, RunningStatus,
    },
    runtime_support::has_terminal_pending_finish,
    turn_item_ledger::CodexTurnItemLedger,
};

use super::{interrupt::CodexInterrupt, thread_settings::CodexSourceThreadSettings};
use crate::service_tier::CodexServiceTier;

pub struct CodexSourceActivation {
    pub native_path: Option<String>,
    pub codex_home: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub runtime_identity: String,
    pub started_at: String,
    pub requested_mode: garcon_contract::chat_modes::PermissionMode,
    pub confirmed_settings: CodexConfirmedThreadSettings,
    pub provider_owns_effort: bool,
    pub settings_timeout: Duration,
    pub admitted_tier: CodexServiceTier,
}

pub(super) struct PendingFinish {
    pub options: FinishSessionOptions,
    pub operation: Option<Rc<CodexOperation>>,
    pub response: Option<AgentFinalResponse>,
}

pub struct CodexSessionSource {
    pub chat_id: String,
    pub thread_id: String,
    pub client: CodexAppServerClient,
    pub codex_home: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub runtime_identity: String,
    pub(super) settings: CodexSourceThreadSettings,
    pub(super) input_lane: Mutex<()>,
    pub(super) interrupt: Rc<CodexInterrupt>,
    pub(super) terminal: Notify,
    state: RefCell<SourceState>,
}

struct SourceState {
    status: RunningStatus,
    idle_since: Option<i64>,
    deliveries: usize,
    pending_finish: Option<PendingFinish>,
    routes: CodexTurnRoutes,
    turn_attempt: u64,
    items: CodexTurnItemLedger,
    live_raw_results: IndexMap<String, String>,
    admission: Admission,
    native_path: Option<String>,
    started_at: String,
    attachment_cleanup: Option<LocalBoxFuture<'static, ()>>,
}

struct Admission {
    tier: CodexServiceTier,
    model: String,
    capacity_retries: usize,
    capacity_failure: Option<(String, String)>,
}

pub(super) struct Reactivation {
    pub started_at: String,
    pub native_path: Option<String>,
    pub model: String,
    pub tier: CodexServiceTier,
    pub operation: Rc<CodexOperation>,
}

impl CodexSessionSource {
    pub fn new(
        thread_id: String,
        client: CodexAppServerClient,
        operation: Rc<CodexOperation>,
        activation: CodexSourceActivation,
    ) -> Self {
        let model = activation.confirmed_settings.model.clone();
        let settings = CodexSourceThreadSettings::new(
            client.clone(),
            thread_id.clone(),
            activation.requested_mode,
            activation.confirmed_settings,
            activation.provider_owns_effort,
            activation.settings_timeout,
        );
        Self {
            chat_id: operation.chat_id.clone(),
            thread_id,
            client,
            codex_home: activation.codex_home,
            model_endpoint_id: activation.model_endpoint_id,
            runtime_identity: activation.runtime_identity,
            settings,
            input_lane: Mutex::new(()),
            interrupt: Rc::new(CodexInterrupt::default()),
            terminal: Notify::new(),
            state: RefCell::new(SourceState {
                status: RunningStatus::Running,
                idle_since: None,
                deliveries: 0,
                pending_finish: None,
                routes: CodexTurnRoutes::new(operation),
                turn_attempt: 0,
                items: CodexTurnItemLedger::default(),
                live_raw_results: IndexMap::new(),
                admission: Admission {
                    tier: activation.admitted_tier,
                    model,
                    capacity_retries: 0,
                    capacity_failure: None,
                },
                native_path: activation.native_path,
                started_at: activation.started_at,
                attachment_cleanup: None,
            }),
        }
    }

    pub fn status(&self) -> RunningStatus {
        self.state.borrow().status
    }

    pub(super) fn set_status(&self, status: RunningStatus) {
        self.state.borrow_mut().status = status;
    }

    pub(super) fn mark_finished(&self, status: RunningStatus, at_ms: i64) {
        let mut state = self.state.borrow_mut();
        state.idle_since = Some(at_ms);
        state.status = status;
    }

    pub(super) fn idle_since(&self) -> Option<i64> {
        self.state.borrow().idle_since
    }

    pub(super) fn begin_delivery(&self) {
        self.state.borrow_mut().deliveries += 1;
    }

    pub(super) fn end_delivery(&self) {
        self.state.borrow_mut().deliveries -= 1;
    }

    pub(super) fn has_deliveries(&self) -> bool {
        self.state.borrow().deliveries > 0
    }

    pub(super) fn take_pending_finish(&self) -> Option<PendingFinish> {
        self.state.borrow_mut().pending_finish.take()
    }

    pub(super) fn set_pending_finish(&self, pending: PendingFinish) {
        let displaced = self.state.borrow_mut().pending_finish.replace(pending);
        drop(displaced);
    }

    pub(super) fn has_terminal_pending_finish(&self) -> bool {
        has_terminal_pending_finish(
            self.state
                .borrow()
                .pending_finish
                .as_ref()
                .map(|pending| &pending.options),
        )
    }

    pub fn routes<T>(&self, read: impl FnOnce(&CodexTurnRoutes) -> T) -> T {
        read(&self.state.borrow().routes)
    }

    pub fn routes_mut<T>(&self, update: impl FnOnce(&mut CodexTurnRoutes) -> T) -> T {
        update(&mut self.state.borrow_mut().routes)
    }

    pub(super) fn active_turn_id(&self) -> Option<String> {
        self.routes(|routes| routes.active_turn_id().map(str::to_owned))
    }

    pub(super) fn is_active_turn(&self, turn_id: &str) -> bool {
        self.routes(|routes| routes.active_turn_id() == Some(turn_id))
    }

    pub(super) fn expect_turn(&self, operation: Rc<CodexOperation>) {
        let displaced = self.routes_mut(|routes| routes.expect_turn(operation));
        drop(displaced);
    }

    pub fn adopt_turn(&self, turn_id: &str, operation: Rc<CodexOperation>) -> bool {
        let Some(displaced) =
            self.routes_mut(|routes| routes.route_turn(turn_id, operation.clone()))
        else {
            return false;
        };
        drop(displaced);
        (operation.publish)(AgentRuntimeEvent::Steerable);
        true
    }

    pub(super) fn turn_attempt(&self) -> u64 {
        self.state.borrow().turn_attempt
    }

    pub(super) fn advance_turn_attempt(&self) -> u64 {
        let mut state = self.state.borrow_mut();
        state.turn_attempt += 1;
        state.turn_attempt
    }

    pub(super) fn with_items<T>(
        &self,
        update: impl FnOnce(&mut CodexTurnItemLedger, &mut IndexMap<String, String>) -> T,
    ) -> T {
        let mut state = self.state.borrow_mut();
        let SourceState {
            items,
            live_raw_results,
            ..
        } = &mut *state;
        update(items, live_raw_results)
    }

    pub(super) fn clear_live_raw_results(&self) {
        self.state.borrow_mut().live_raw_results.clear();
    }

    pub(super) fn admitted_tier(&self) -> CodexServiceTier {
        self.state.borrow().admission.tier
    }

    pub(super) fn admits_model(&self, model: &str) -> bool {
        self.state.borrow().admission.model == model
    }

    pub(super) fn capacity_retries(&self) -> usize {
        self.state.borrow().admission.capacity_retries
    }

    pub(super) fn set_capacity_retries(&self, retries: usize) {
        self.state.borrow_mut().admission.capacity_retries = retries;
    }

    pub(super) fn set_capacity_failure(&self, turn_id: String, message: String) {
        self.state.borrow_mut().admission.capacity_failure = Some((turn_id, message));
    }

    pub(super) fn take_capacity_failure(&self) -> Option<(String, String)> {
        self.state.borrow_mut().admission.capacity_failure.take()
    }

    pub(super) fn native_path(&self) -> Option<String> {
        self.state.borrow().native_path.clone()
    }

    pub(super) fn set_native_path(&self, path: String) {
        self.state.borrow_mut().native_path = Some(path);
    }

    pub(super) fn started_at(&self) -> String {
        self.state.borrow().started_at.clone()
    }

    pub(super) fn take_attachment_cleanup(&self) -> Option<LocalBoxFuture<'static, ()>> {
        self.state.borrow_mut().attachment_cleanup.take()
    }

    pub(super) fn set_attachment_cleanup(&self, cleanup: LocalBoxFuture<'static, ()>) {
        let displaced = self.state.borrow_mut().attachment_cleanup.replace(cleanup);
        drop(displaced);
    }

    pub(super) fn reactivate(&self, reactivation: Reactivation) {
        let displaced = {
            let mut state = self.state.borrow_mut();
            if let Some(path) = reactivation.native_path {
                state.native_path = Some(path);
            }
            state.status = RunningStatus::Running;
            state.started_at = reactivation.started_at;
            state.idle_since = None;
            state.live_raw_results.clear();
            state.admission = Admission {
                tier: reactivation.tier,
                model: reactivation.model,
                capacity_retries: 0,
                capacity_failure: None,
            };
            state.turn_attempt += 1;
            (
                state.pending_finish.take(),
                state.routes.reactivate(reactivation.operation),
            )
        };
        drop(displaced);
    }
}

pub type RetiredSource = (Rc<CodexSessionSource>, DisplacedOperations);

#[derive(Default)]
pub struct CodexSourceRegistry {
    active: IndexMap<String, Rc<CodexSessionSource>>,
    sources: IndexMap<usize, Rc<CodexSessionSource>>,
    latest_by_chat: IndexMap<String, Rc<CodexSessionSource>>,
}

impl CodexSourceRegistry {
    pub fn active(&self, thread_id: &str) -> Option<Rc<CodexSessionSource>> {
        self.active.get(thread_id).cloned()
    }

    pub fn latest_for_chat(&self, chat_id: &str) -> Option<Rc<CodexSessionSource>> {
        self.latest_by_chat.get(chat_id).cloned()
    }

    pub(super) fn for_client(
        &self,
        client: &CodexAppServerClient,
    ) -> Option<Rc<CodexSessionSource>> {
        self.sources.get(&client.identity()).cloned()
    }

    pub(super) fn active_sources(&self) -> impl Iterator<Item = &Rc<CodexSessionSource>> {
        self.active.values()
    }

    pub(super) fn all_sources(&self) -> impl Iterator<Item = &Rc<CodexSessionSource>> {
        self.sources.values()
    }

    pub fn session_for_client_thread(
        &self,
        client: &CodexAppServerClient,
        thread_id: &str,
    ) -> Option<Rc<CodexSessionSource>> {
        self.active(thread_id)
            .filter(|source| source.client.identity() == client.identity())
    }

    pub fn source_for_client_thread(
        &self,
        client: &CodexAppServerClient,
        thread_id: &str,
    ) -> Option<Rc<CodexSessionSource>> {
        self.sources
            .get(&client.identity())
            .filter(|source| source.thread_id == thread_id)
            .cloned()
    }

    pub fn source_for_client_turn(
        &self,
        client: &CodexAppServerClient,
        thread_id: &str,
        turn_id: &str,
    ) -> Option<(Rc<CodexSessionSource>, Rc<CodexOperation>)> {
        let source = self.source_for_client_thread(client, thread_id)?;
        let operation = source.routes(|routes| routes.operation_for_turn(turn_id).cloned())?;
        Some((source, operation))
    }

    #[must_use = "drop retired sources only after releasing the registry borrow"]
    pub fn activate(&mut self, source: Rc<CodexSessionSource>) -> Vec<RetiredSource> {
        let latest = self.latest_for_chat(&source.chat_id);
        let active = self.active(&source.thread_id);
        let mut retired = Vec::new();
        for previous in [latest, active].into_iter().flatten() {
            if !Rc::ptr_eq(&previous, &source)
                && let Some(previous) = self.retire(&previous.client)
            {
                retired.push(previous);
            }
        }
        self.active.insert(source.thread_id.clone(), source.clone());
        self.latest_by_chat
            .insert(source.chat_id.clone(), source.clone());
        self.sources.insert(source.client.identity(), source);
        retired
    }

    pub fn finish(&mut self, source: &CodexSessionSource) {
        if self
            .active
            .get(&source.thread_id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), source))
        {
            self.active.shift_remove(&source.thread_id);
        }
    }

    #[must_use = "drop a retired source only after releasing the registry borrow"]
    pub fn retire(&mut self, client: &CodexAppServerClient) -> Option<RetiredSource> {
        let source = self.sources.shift_remove(&client.identity())?;
        self.finish(&source);
        if self
            .latest_by_chat
            .get(&source.chat_id)
            .is_some_and(|current| Rc::ptr_eq(current, &source))
        {
            self.latest_by_chat.shift_remove(&source.chat_id);
        }
        let displaced = source.routes_mut(CodexTurnRoutes::retire);
        source.interrupt.clear();
        source.settings.retire();
        source.terminal.notify_waiters();
        Some((source, displaced))
    }

    pub fn for_release(
        &self,
        chat_id: &str,
        thread_id: Option<&str>,
    ) -> Vec<Rc<CodexSessionSource>> {
        self.sources
            .values()
            .filter(|source| {
                source.chat_id == chat_id && Some(source.thread_id.as_str()) == thread_id
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::app_server::{
        client::CodexAppServerClientOptions,
        operation_routes::codex_operation,
        request_builders::{
            CodexThreadSettings, CodexThreadSettingsSandboxPolicy,
            thread_settings_target_from_snapshot,
        },
    };
    use garcon_contract::chat_modes::PermissionMode;

    use super::*;

    fn source(chat: &str, thread: &str, run: &str) -> Rc<CodexSessionSource> {
        let operation = codex_operation(chat, run, Rc::new(|_| {}));
        let client = CodexAppServerClient::new(CodexAppServerClientOptions::new(Rc::new(|_| {
            unreachable!("routing does not start a process")
        })));
        let source = Rc::new(CodexSessionSource::new(
            thread.into(),
            client,
            operation.clone(),
            CodexSourceActivation {
                native_path: None,
                codex_home: None,
                model_endpoint_id: None,
                runtime_identity: "synthetic".into(),
                started_at: "2026-02-21T10:00:00.000Z".into(),
                requested_mode: garcon_contract::chat_modes::PermissionMode::Default,
                confirmed_settings: thread_settings_target_from_snapshot(
                    &CodexThreadSettings {
                        model: "model".into(),
                        service_tier: None,
                        effort: None,
                        approval_policy: serde_json::json!("never"),
                        approvals_reviewer: "user".into(),
                        sandbox_policy: CodexThreadSettingsSandboxPolicy {
                            kind: "readOnly".into(),
                            fields: serde_json::Map::new(),
                        },
                    },
                    PermissionMode::Default,
                ),
                provider_owns_effort: true,
                settings_timeout: Duration::from_secs(1),
                admitted_tier: CodexServiceTier::Default,
            },
        ));
        assert!(source.adopt_turn("turn-1", operation));
        source
    }

    struct ReadsSourceOnDrop {
        source: std::rc::Weak<CodexSessionSource>,
        reads: Rc<std::cell::Cell<usize>>,
    }

    impl Drop for ReadsSourceOnDrop {
        fn drop(&mut self) {
            if let Some(source) = self.source.upgrade() {
                assert_eq!(source.status(), RunningStatus::Running);
                source.routes(CodexTurnRoutes::operation_for_start);
                self.reads.set(self.reads.get() + 1);
            }
        }
    }

    #[test]
    fn values_displaced_from_the_state_drop_after_its_borrow_is_released() {
        let managed = source("chat", "thread", "initial-run");
        let reads = Rc::new(std::cell::Cell::new(0));
        let guard = || ReadsSourceOnDrop {
            source: Rc::downgrade(&managed),
            reads: reads.clone(),
        };
        let reading_operation = |run: &str| {
            let guard = guard();
            codex_operation(
                "chat",
                run,
                Rc::new(move |_| assert!(guard.source.upgrade().is_some())),
            )
        };
        let reactivation = |operation| Reactivation {
            started_at: "2026-02-21T10:00:00.000Z".into(),
            native_path: None,
            model: "model".into(),
            tier: CodexServiceTier::Default,
            operation,
        };

        managed.reactivate(reactivation(reading_operation("reactivated-run")));
        managed.set_pending_finish(PendingFinish {
            options: FinishSessionOptions::default(),
            operation: Some(reading_operation("pending-run")),
            response: None,
        });
        managed.reactivate(reactivation(codex_operation(
            "chat",
            "next-run",
            Rc::new(|_| {}),
        )));
        assert_eq!(reads.get(), 2);

        for _ in 0..2 {
            managed.set_pending_finish(PendingFinish {
                options: FinishSessionOptions::default(),
                operation: Some(reading_operation("deferred-run")),
                response: None,
            });
        }
        assert_eq!(reads.get(), 3);

        managed.expect_turn(reading_operation("expected-run"));
        managed.expect_turn(codex_operation("chat", "replacement-run", Rc::new(|_| {})));
        assert_eq!(reads.get(), 4);

        let cleanup = guard();
        managed.set_attachment_cleanup(Box::pin(async move { drop(cleanup) }));
        managed.set_attachment_cleanup(Box::pin(async {}));
        assert_eq!(reads.get(), 5);

        let mut registry = CodexSourceRegistry::default();
        assert!(registry.activate(managed.clone()).is_empty());
        assert!(managed.adopt_turn("turn-2", reading_operation("adopted-run")));
        assert!(registry.retire(&managed.client).is_some());
        assert_eq!(reads.get(), 6);
    }

    struct ReadsRegistryOnDrop {
        registry: std::rc::Weak<RefCell<CodexSourceRegistry>>,
        reads: Rc<std::cell::Cell<usize>>,
    }

    impl Drop for ReadsRegistryOnDrop {
        fn drop(&mut self) {
            if let Some(registry) = self.registry.upgrade() {
                registry.borrow().active_sources().count();
                self.reads.set(self.reads.get() + 1);
            }
        }
    }

    #[test]
    fn retired_operations_drop_after_the_registry_borrow_is_released() {
        let registry = Rc::new(RefCell::new(CodexSourceRegistry::default()));
        let reads = Rc::new(std::cell::Cell::new(0));
        let reading_operation = |run: &str| {
            let guard = ReadsRegistryOnDrop {
                registry: Rc::downgrade(&registry),
                reads: reads.clone(),
            };
            codex_operation(
                "chat",
                run,
                Rc::new(move |_| assert!(guard.registry.upgrade().is_some())),
            )
        };

        let first = source("chat", "thread", "first-run");
        let activated = registry.borrow_mut().activate(first.clone());
        assert!(activated.is_empty());
        assert!(first.adopt_turn("first-turn", reading_operation("first-adopted")));
        let replacement = source("chat", "thread", "replacement-run");
        let retired = registry.borrow_mut().activate(replacement.clone());
        assert_eq!(retired.len(), 1);
        assert_eq!(reads.get(), 0);
        drop(retired);
        assert_eq!(reads.get(), 1);

        assert!(
            replacement.adopt_turn("replacement-turn", reading_operation("replacement-adopted"))
        );
        let retired = registry.borrow_mut().retire(&replacement.client);
        assert!(retired.is_some());
        assert_eq!(reads.get(), 1);
        drop(retired);
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn publishes_steerable_once_per_turn_regardless_of_which_start_path_wins() {
        let managed = source("chat", "thread", "unused");
        let steerable_turns = Rc::new(RefCell::new(Vec::new()));
        let publisher = {
            let managed = Rc::downgrade(&managed);
            let steerable_turns = steerable_turns.clone();
            Rc::new(move |event| {
                assert!(matches!(event, AgentRuntimeEvent::Steerable));
                let managed = managed.upgrade().unwrap();
                let turn_id = managed.routes_mut(|routes| {
                    let turn_id = routes.active_turn_id().unwrap().to_owned();
                    assert_eq!(routes.operation_for_turn(&turn_id).unwrap().run_id, "run");
                    turn_id
                });
                steerable_turns.borrow_mut().push(turn_id);
            })
        };
        let operation = codex_operation("chat", "run", publisher);
        drop(managed.routes_mut(|routes| routes.reactivate(operation.clone())));
        assert!(steerable_turns.borrow().is_empty());

        for (turn_id, expected) in [("managed", 1), ("notification", 2), ("retry", 3)] {
            managed.routes_mut(CodexTurnRoutes::finish_active_turn);
            managed.expect_turn(operation.clone());
            let owner = managed.routes(CodexTurnRoutes::operation_for_start);
            assert!(managed.adopt_turn(turn_id, owner));
            assert_eq!(steerable_turns.borrow().len(), expected);
            assert!(!managed.adopt_turn(turn_id, operation.clone()));
            assert_eq!(steerable_turns.borrow().len(), expected);
        }
        assert_eq!(
            *steerable_turns.borrow(),
            ["managed", "notification", "retry"]
        );
    }

    #[test]
    fn scopes_turn_identity_to_the_client_and_thread_even_after_finish() {
        let a = source("a", "thread-a", "run-a");
        let b = source("b", "thread-b", "run-b");
        let mut registry = CodexSourceRegistry::default();
        assert!(registry.activate(a.clone()).is_empty());
        assert!(registry.activate(b.clone()).is_empty());
        assert!(
            registry
                .source_for_client_turn(&a.client, "thread-b", "turn-1")
                .is_none()
        );
        assert!(
            registry
                .source_for_client_turn(&b.client, "thread-b", "foreign")
                .is_none()
        );
        registry.finish(&a);
        assert!(
            registry
                .session_for_client_thread(&a.client, "thread-a")
                .is_none()
        );
        let (source, operation) = registry
            .source_for_client_turn(&a.client, "thread-a", "turn-1")
            .unwrap();
        assert!(Rc::ptr_eq(&source, &a));
        assert_eq!(operation.run_id, "run-a");
        assert!(Rc::ptr_eq(
            &registry.for_release("a", Some("thread-a"))[0],
            &a
        ));
        assert!(registry.for_release("b", Some("thread-a")).is_empty());
        assert!(registry.retire(&a.client).is_some());
        assert!(
            registry
                .source_for_client_turn(&a.client, "thread-a", "turn-1")
                .is_none()
        );
        assert!(a.routes(|routes| routes.operation_for_turn("turn-1").is_none()));
        assert!(registry.active("thread-b").is_some());
    }

    #[test]
    fn replacing_a_source_cannot_remove_a_sibling_or_let_an_old_exit_remove_the_replacement() {
        let old = source("a", "thread-a", "old-run");
        let new = source("a", "thread-a", "new-run");
        let sibling = source("b", "thread-b", "sibling-run");
        let mut registry = CodexSourceRegistry::default();
        assert!(registry.activate(old.clone()).is_empty());
        assert!(registry.activate(sibling.clone()).is_empty());
        let retired = registry.activate(new.clone());
        assert_eq!(retired.len(), 1);
        assert!(Rc::ptr_eq(&retired[0].0, &old));
        assert!(registry.retire(&old.client).is_none());
        assert!(Rc::ptr_eq(&registry.latest_for_chat("a").unwrap(), &new));
        assert!(Rc::ptr_eq(&registry.active("thread-b").unwrap(), &sibling));
    }

    #[test]
    fn tlv5_l07_04_l07_10_test_07_retired_sources_release_routes_and_callbacks_without_disturbing_peers()
     {
        let mut registry = CodexSourceRegistry::default();
        let peer = source("peer", "peer-thread", "peer-run");
        assert!(registry.activate(peer.clone()).is_empty());

        for generation in 0..32 {
            let managed = source("managed", "managed-thread", "initial-run");
            let retired_source = Rc::downgrade(&managed);
            assert!(registry.activate(managed.clone()).is_empty());

            let counts = Rc::new(RefCell::new(Vec::new()));
            let weak_callback_state = Rc::downgrade(&counts);
            let early = codex_operation(
                "managed",
                "early-run",
                Rc::new({
                    let counts = counts.clone();
                    move |_| counts.borrow_mut().push("early")
                }),
            );
            let weak_early = Rc::downgrade(&early);
            let late = codex_operation(
                "managed",
                "late-run",
                Rc::new({
                    let counts = counts.clone();
                    move |_| counts.borrow_mut().push("late")
                }),
            );
            let weak_late = Rc::downgrade(&late);
            drop(managed.routes_mut(|routes| routes.reactivate(early.clone())));
            assert!(managed.adopt_turn("collision", early));
            assert!(managed.routes_mut(|routes| routes.mark_terminal("collision")));
            drop(managed.routes_mut(|routes| routes.reactivate(late.clone())));
            assert!(
                !managed.adopt_turn("collision", late.clone()),
                "a duplicate native turn may not replace its writer"
            );
            assert!(managed.adopt_turn("successor", late));

            assert!(
                registry
                    .source_for_client_turn(&peer.client, "managed-thread", "collision")
                    .is_none()
            );
            assert!(
                registry
                    .source_for_client_turn(&managed.client, "peer-thread", "turn-1")
                    .is_none()
            );
            assert_eq!(
                registry
                    .source_for_client_turn(&managed.client, "managed-thread", "collision")
                    .unwrap()
                    .1
                    .run_id,
                "early-run",
                "generation {generation}"
            );
            assert_eq!(*counts.borrow(), ["early", "late"]);
            drop(counts);

            assert!(Rc::ptr_eq(
                &registry.retire(&managed.client).unwrap().0,
                &managed
            ));
            assert!(
                registry
                    .source_for_client_turn(&managed.client, "managed-thread", "successor")
                    .is_none()
            );
            assert!(managed.routes(|routes| routes.operation_for_turn("collision").is_none()));
            assert!(
                weak_early.upgrade().is_none(),
                "retained an old turn callback"
            );
            drop(managed);
            assert!(retired_source.upgrade().is_none());
            assert!(weak_late.upgrade().is_none());
            assert!(weak_callback_state.upgrade().is_none());
            assert_eq!(registry.active_sources().count(), 1);
            assert_eq!(registry.all_sources().count(), 1);
            assert!(registry.latest_for_chat("managed").is_none());
            assert_eq!(
                registry
                    .source_for_client_turn(&peer.client, "peer-thread", "turn-1")
                    .unwrap()
                    .1
                    .run_id,
                "peer-run"
            );
        }
    }
}
