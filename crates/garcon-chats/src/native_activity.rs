//! Advisory native transcript drift detection. It never mutates the ledger.

use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::{
    executors::effective_executor_id,
    ws_events::{ChatOperationalNoticeDetail, ChatOperationalNoticeType},
};
use garcon_interface::{
    native_history::{AgentNativeActivityProbe, AgentNativeActivityResult},
    resources::ExecutorResult,
    transcript::AgentNativeSessionRef,
};
use garcon_js::date_parse::date_parse;
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerKey, TranscriptLedgerStore},
};
use serde_json::Value;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{native_activity_page_reader::NativeActivityCheck, store::ChatRegistry};

pub const NATIVE_TRANSCRIPT_DRIFT_NOTICE: &str =
    "The transcript may have changed outside Garcon. Consider reloading from native history.";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct NativeActivityBinding {
    pub view_id: TranscriptViewId,
    pub session_ordinal: u64,
    pub native_session: AgentNativeSessionRef,
    pub provider_ordinal: u64,
    pub provider_at: String,
}

pub type NativeActivityBindingReader =
    dyn Fn(&str) -> ExecutorResult<Option<NativeActivityBinding>>;
pub type NativeActivityProbeLookup =
    dyn Fn(&str, Option<&str>) -> Option<Rc<dyn AgentNativeActivityProbe>>;
pub type OperationalNotice = dyn Fn(
    &str,
    ChatOperationalNoticeType,
    &str,
    ChatOperationalNoticeDetail,
) -> ExecutorResult<()>;

pub struct NativeTranscriptActivityOptions {
    pub registry: Rc<ChatRegistry>,
    pub store: Rc<TranscriptLedgerStore>,
    pub read_binding: Rc<NativeActivityBindingReader>,
    pub probe_for: Rc<NativeActivityProbeLookup>,
    pub owns_execution: Rc<dyn Fn(&str) -> bool>,
    pub notify_operational_notice: Rc<OperationalNotice>,
}

struct Eligibility {
    executor_id: String,
    agent_id: String,
    binding: NativeActivityBinding,
}

impl Eligibility {
    fn matches(&self, other: &Self) -> bool {
        let left = &self.binding;
        let right = &other.binding;
        self.executor_id == other.executor_id
            && self.agent_id == other.agent_id
            && left.view_id == right.view_id
            && left.session_ordinal == right.session_ordinal
            && left.provider_ordinal == right.provider_ordinal
            && left.provider_at == right.provider_at
            && left.native_session.owner_id == right.native_session.owner_id
            && left.native_session.schema_version == right.native_session.schema_version
            && equal_json(
                left.native_session.value.as_value(),
                right.native_session.value.as_value(),
            )
    }
}

struct Attempt {
    key: Option<LedgerKey>,
    eligibility: Eligibility,
    cancellation: CancellationToken,
}

struct Activity {
    options: NativeTranscriptActivityOptions,
    pending: RefCell<HashMap<String, Rc<Attempt>>>,
    logger: ScopedLogger,
}

pub struct NativeTranscriptActivity(Rc<Activity>);

impl NativeTranscriptActivity {
    pub fn new(options: NativeTranscriptActivityOptions) -> Self {
        Self(Rc::new(Activity {
            options,
            pending: RefCell::default(),
            logger: create_logger("ledger:native-activity"),
        }))
    }
    fn begin_activation(&self, chat_id: &str) {
        let store = &self.0.options.store;
        if !store.uses_managed_residency() {
            let activity = self.0.clone();
            let Some((attempt, probe)) =
                activity.admit(chat_id, None, activity.read_eligibility(chat_id))
            else {
                return;
            };
            let deadline = Instant::now() + PROBE_TIMEOUT;
            let chat_id = chat_id.to_owned();
            tokio::task::spawn_local(async move {
                activity
                    .finish_check(&chat_id, attempt, probe, deadline)
                    .await;
            });
            return;
        }
        let Ok(key) = store.capture_chat_key(chat_id) else {
            return;
        };
        let chat_id = chat_id.to_owned();
        let activity = self.0.clone();
        let deadline = Instant::now() + PROBE_TIMEOUT;
        tokio::task::spawn_local(async move {
            activity.check(&chat_id, key, deadline).await;
        });
    }
}

impl NativeActivityCheck for NativeTranscriptActivity {
    fn request_activation_check(&self, chat_id: &str) {
        self.begin_activation(chat_id);
    }

    fn schedule_activation_check(self: Rc<Self>, chat_id: String) {
        if self.0.options.store.uses_managed_residency() {
            self.begin_activation(&chat_id);
        } else {
            tokio::task::spawn_local(async move { self.begin_activation(&chat_id) });
        }
    }
}

impl Activity {
    async fn check(&self, chat_id: &str, key: LedgerKey, deadline: Instant) {
        let eligible = tokio::time::timeout_at(deadline, self.eligibility(chat_id, &key)).await;
        if !self.is_current(&key) {
            return;
        }
        let eligible = match eligible {
            Ok(eligible) => eligible,
            Err(_) => {
                self.warn(
                    "Native transcript activity check timed out",
                    chat_id,
                    "NATIVE_ACTIVITY_CHECK_TIMEOUT",
                    None,
                );
                return;
            }
        };
        if let Some((attempt, probe)) = self.admit(chat_id, Some(key), eligible) {
            self.finish_check(chat_id, attempt, probe, deadline).await;
        }
    }

    fn admit(
        &self,
        chat_id: &str,
        key: Option<LedgerKey>,
        eligible: ExecutorResult<Option<(Eligibility, Rc<dyn AgentNativeActivityProbe>)>>,
    ) -> Option<(Rc<Attempt>, Rc<dyn AgentNativeActivityProbe>)> {
        let (eligibility, probe) = match eligible {
            Ok(Some(eligible)) => eligible,
            result => {
                if let Some(current) = self.pending.borrow_mut().remove(chat_id) {
                    current.cancellation.cancel();
                }
                if result.is_err() {
                    self.warn(
                        "Native transcript activity eligibility failed",
                        chat_id,
                        "NATIVE_ACTIVITY_ELIGIBILITY_FAILED",
                        None,
                    );
                }
                return None;
            }
        };
        let attempt = {
            let mut pending = self.pending.borrow_mut();
            if let Some(current) = pending.get(chat_id) {
                if current.key == key && current.eligibility.matches(&eligibility) {
                    return None;
                }
                current.cancellation.cancel();
            }
            let attempt = Rc::new(Attempt {
                key,
                eligibility,
                cancellation: CancellationToken::new(),
            });
            pending.insert(chat_id.to_owned(), attempt.clone());
            attempt
        };
        Some((attempt, probe))
    }

    async fn finish_check(
        &self,
        chat_id: &str,
        attempt: Rc<Attempt>,
        probe: Rc<dyn AgentNativeActivityProbe>,
        deadline: Instant,
    ) {
        let result = self.run(chat_id, &attempt, probe, deadline).await;
        if self
            .pending
            .borrow()
            .get(chat_id)
            .is_some_and(|owner| Rc::ptr_eq(owner, &attempt))
        {
            self.pending.borrow_mut().remove(chat_id);
        }
        if result.is_err() {
            self.warn(
                "Native transcript activity check failed",
                chat_id,
                "NATIVE_ACTIVITY_CHECK_FAILED",
                None,
            );
        }
    }

    fn is_current(&self, key: &LedgerKey) -> bool {
        self.options
            .store
            .capture_chat_key(key.chat_id())
            .is_ok_and(|current| current == *key)
    }

    async fn eligibility(
        &self,
        chat_id: &str,
        key: &LedgerKey,
    ) -> ExecutorResult<Option<(Eligibility, Rc<dyn AgentNativeActivityProbe>)>> {
        if !self.is_current(key) || (self.options.owns_execution)(chat_id) {
            return Ok(None);
        }
        let Some(_pin) = self.options.store.probe_existing_pinned(key).await? else {
            return Ok(None);
        };
        if !self.is_current(key) {
            return Ok(None);
        }
        self.read_eligibility(chat_id)
    }

    fn read_eligibility(
        &self,
        chat_id: &str,
    ) -> ExecutorResult<Option<(Eligibility, Rc<dyn AgentNativeActivityProbe>)>> {
        if (self.options.owns_execution)(chat_id) {
            return Ok(None);
        }
        let Some(entry) = self.options.registry.get_chat(chat_id) else {
            return Ok(None);
        };
        let Some(probe) = (self.options.probe_for)(&entry.agent_id, entry.executor_id.as_deref())
        else {
            return Ok(None);
        };
        let Some(binding) = (self.options.read_binding)(chat_id)? else {
            return Ok(None);
        };
        Ok(Some((
            Eligibility {
                executor_id: effective_executor_id(entry.executor_id.as_deref()),
                agent_id: entry.agent_id,
                binding,
            },
            probe,
        )))
    }

    async fn run(
        &self,
        chat_id: &str,
        attempt: &Attempt,
        probe: Rc<dyn AgentNativeActivityProbe>,
        deadline: Instant,
    ) -> ExecutorResult<()> {
        let key = &attempt.eligibility;
        let cancel = &attempt.cancellation;
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            result = probe.last_activity(key.binding.native_session.clone(), cancel.clone()) => result,
            () = sleep_until(deadline) => {
                self.warn("Native transcript activity check timed out", chat_id, "NATIVE_ACTIVITY_CHECK_TIMEOUT", None);
                cancel.cancel();
                return Ok(());
            }
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        let native_at = match outcome {
            Ok(AgentNativeActivityResult::Ready { value }) => value.last_entry_at,
            Ok(AgentNativeActivityResult::Unavailable) => None,
            Err(_) => {
                self.warn(
                    "Native transcript activity probe failed",
                    chat_id,
                    "NATIVE_ACTIVITY_PROBE_FAILED",
                    Some(&key.agent_id),
                );
                None
            }
        };
        let Some(native_at) = native_at else {
            return Ok(());
        };
        let Some(observed_at) = date_parse(&native_at) else {
            self.warn(
                "Native transcript activity probe returned an invalid timestamp",
                chat_id,
                "NATIVE_ACTIVITY_INVALID_TIMESTAMP",
                Some(&key.agent_id),
            );
            return Ok(());
        };
        let current = if let Some(key) = attempt.key.as_ref() {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                () = sleep_until(deadline) => return Ok(()),
                current = self.eligibility(chat_id, key) => current?,
            }
        } else {
            self.read_eligibility(chat_id)?
        };
        let Some((current, _)) = current else {
            return Ok(());
        };
        if !cancel.is_cancelled()
            && self
                .pending
                .borrow()
                .get(chat_id)
                .is_some_and(|owner| std::ptr::eq(owner.as_ref(), attempt))
            && key.matches(&current)
            && date_parse(&current.binding.provider_at)
                .is_some_and(|provider_at| observed_at > provider_at)
        {
            (self.options.notify_operational_notice)(
                chat_id,
                ChatOperationalNoticeType::Warning,
                NATIVE_TRANSCRIPT_DRIFT_NOTICE,
                ChatOperationalNoticeDetail::NativeTranscriptDrift,
            )?;
        }
        Ok(())
    }

    fn warn(&self, message: &str, chat_id: &str, code: &str, agent_id: Option<&str>) {
        let agent_id = agent_id
            .map(|id| format!(", agentId: {id}"))
            .unwrap_or_default();
        self.logger.warn(&format!(
            "{message} {{ chatId: {chat_id}, reason: activation, code: {code}{agent_id} }}"
        ));
    }
}

// Native references compare by JSON value, but JavaScript's deep equality
// also distinguishes the sign of zero.
fn equal_json(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            left.as_f64().map(f64::to_bits) == right.as_f64().map(f64::to_bits)
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| equal_json(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right.get(key).is_some_and(|other| equal_json(value, other))
                })
        }
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use async_trait::async_trait;
    use garcon_interface::native_history::AgentNativeActivity;
    use garcon_ledger::contracts::transcript_view_id;
    use serde_json::json;
    use tokio::{
        sync::{mpsc, oneshot},
        task::LocalSet,
    };

    use super::*;
    use crate::store::ChatRegistryPatch;

    const CHAT: &str = "1000000000000001";
    const AT: &str = "2026-11-28T10:00:00.000Z";
    const LATER: &str = "2026-11-28T10:00:00.001Z";

    struct ProbeRequest {
        cancellation: CancellationToken,
        answer: oneshot::Sender<AgentNativeActivityResult>,
    }

    impl ProbeRequest {
        fn finish(self, at: &str) {
            self.answer
                .send(AgentNativeActivityResult::Ready {
                    value: AgentNativeActivity {
                        last_entry_at: Some(at.into()),
                    },
                })
                .unwrap();
        }
    }

    struct Probe(mpsc::UnboundedSender<ProbeRequest>);

    #[async_trait(?Send)]
    impl AgentNativeActivityProbe for Probe {
        async fn last_activity(
            &self,
            native_session: AgentNativeSessionRef,
            cancellation: CancellationToken,
        ) -> ExecutorResult<AgentNativeActivityResult> {
            assert_eq!(native_session.owner_id, "shell");
            let (answer, result) = oneshot::channel();
            self.0
                .send(ProbeRequest {
                    cancellation,
                    answer,
                })
                .unwrap();
            Ok(result.await?)
        }
    }

    struct Fixture {
        _temporary: tempfile::TempDir,
        service: NativeTranscriptActivity,
        registry: Rc<ChatRegistry>,
        binding: Rc<RefCell<NativeActivityBinding>>,
        owns_execution: Rc<Cell<bool>>,
        probes: mpsc::UnboundedReceiver<ProbeRequest>,
        notices: Rc<RefCell<Vec<String>>>,
    }

    async fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let entry = json!({
            "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
            "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
            "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null,
        });
        std::fs::write(
            directory.path().join("chats.json"),
            json!({
                "version":6, "sessions":{(CHAT):entry},
            })
            .to_string(),
        )
        .unwrap();
        let registry = ChatRegistry::open(directory.path()).await.unwrap();
        let binding = Rc::new(RefCell::new(NativeActivityBinding {
            view_id: transcript_view_id("view").unwrap(),
            session_ordinal: 1,
            native_session: AgentNativeSessionRef {
                owner_id: "shell".into(),
                schema_version: 1,
                value: json!({"id":"fixture"}).into(),
            },
            provider_ordinal: 2,
            provider_at: AT.into(),
        }));
        let owns_execution = Rc::new(Cell::new(false));
        let notices = Rc::new(RefCell::new(Vec::new()));
        let (send, probes) = mpsc::unbounded_channel();
        let probe: Rc<dyn AgentNativeActivityProbe> = Rc::new(Probe(send));
        let store = Rc::new(
            TranscriptLedgerStore::new(
                &directory.path().join("ledgers").to_string_lossy(),
                Default::default(),
            )
            .unwrap(),
        );
        let service = NativeTranscriptActivity::new(NativeTranscriptActivityOptions {
            registry: registry.clone(),
            store,
            read_binding: {
                let binding = binding.clone();
                Rc::new(move |_| Ok(Some(binding.borrow().clone())))
            },
            probe_for: Rc::new(move |agent, executor| {
                assert!(matches!(agent, "shell" | "pi"));
                assert!(executor.is_none());
                Some(probe.clone())
            }),
            owns_execution: {
                let owned = owns_execution.clone();
                Rc::new(move |_| owned.get())
            },
            notify_operational_notice: {
                let notices = notices.clone();
                Rc::new(move |chat, notice_type, message, detail| {
                    assert_eq!(chat, CHAT);
                    assert_eq!(notice_type, ChatOperationalNoticeType::Warning);
                    assert_eq!(detail, ChatOperationalNoticeDetail::NativeTranscriptDrift);
                    notices.borrow_mut().push(message.into());
                    Ok(())
                })
            },
        });
        Fixture {
            _temporary: directory,
            service,
            registry,
            binding,
            owns_execution,
            probes,
            notices,
        }
    }

    #[tokio::test]
    async fn coalesces_equal_checks_and_supersedes_when_only_the_watermark_ordinal_changes() {
        let mut fixture = fixture().await;
        let tasks = LocalSet::new();
        tasks
            .run_until(async {
                fixture.service.request_activation_check(CHAT);
                let first = fixture.probes.recv().await.unwrap();
                fixture.service.request_activation_check(CHAT);
                tokio::task::yield_now().await;
                assert!(fixture.probes.try_recv().is_err());
                fixture.binding.borrow_mut().provider_ordinal += 1;
                fixture.service.request_activation_check(CHAT);
                first.cancellation.cancelled().await;
                let _ = first.answer.send(AgentNativeActivityResult::Ready {
                    value: AgentNativeActivity {
                        last_entry_at: Some(LATER.into()),
                    },
                });
                let second = fixture.probes.recv().await.unwrap();
                assert!(!second.cancellation.is_cancelled());
                second.finish(LATER);
            })
            .await;
        tasks.await;
        assert_eq!(*fixture.notices.borrow(), [NATIVE_TRANSCRIPT_DRIFT_NOTICE]);
        assert!(fixture.service.0.pending.borrow().is_empty());
    }

    #[tokio::test]
    async fn tlv5_l09_04_supersedes_and_fences_every_changed_eligibility_dimension() {
        type Change = (&'static str, fn(&Fixture));
        let changes: [Change; 6] = [
            ("view", |f| {
                f.binding.borrow_mut().view_id = transcript_view_id("replacement-view").unwrap();
            }),
            ("agent", |f| {
                f.registry
                    .update_chat(
                        CHAT,
                        ChatRegistryPatch {
                            agent_id: Some("pi".into()),
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
            }),
            ("session ordinal", |f| {
                f.binding.borrow_mut().session_ordinal += 1
            }),
            ("native reference", |f| {
                f.binding.borrow_mut().native_session.value = json!({"id":"replacement"}).into();
            }),
            ("provider ordinal at the same timestamp", |f| {
                f.binding.borrow_mut().provider_ordinal += 1;
            }),
            ("provider timestamp at the same ordinal", |f| {
                f.binding.borrow_mut().provider_at = LATER.into();
            }),
        ];
        const NEWER: &str = "2026-11-28T10:00:00.002Z";

        for (dimension, change) in changes {
            for supersede in [false, true] {
                let mut f = fixture().await;
                let tasks = LocalSet::new();
                tasks
                    .run_until(async {
                        f.service.request_activation_check(CHAT);
                        let mut stale = f.probes.recv().await.unwrap();
                        change(&f);
                        if supersede {
                            f.service.request_activation_check(CHAT);
                            stale.cancellation.cancelled().await;
                            let replacement = f.probes.recv().await.unwrap();
                            stale.answer.closed().await;
                            assert!(f.notices.borrow().is_empty(), "{dimension}");
                            f.service.request_activation_check(CHAT);
                            assert_eq!(f.service.0.pending.borrow().len(), 1, "{dimension}");
                            assert!(!replacement.cancellation.is_cancelled(), "{dimension}");
                            replacement.finish(NEWER);
                        } else {
                            assert!(!stale.cancellation.is_cancelled(), "{dimension}");
                            stale.finish(NEWER);
                        }
                        f.registry.flush().await.unwrap();
                    })
                    .await;
                tasks.await;
                assert!(
                    f.probes.try_recv().is_err(),
                    "{dimension}: duplicate attempt"
                );
                assert_eq!(
                    f.notices.borrow().len(),
                    usize::from(supersede),
                    "{dimension}"
                );
                assert!(f.service.0.pending.borrow().is_empty(), "{dimension}");
            }
        }
    }

    #[tokio::test]
    async fn rechecks_ownership_and_the_exact_binding_before_publishing() {
        let mut fixture = fixture().await;
        for test in 0..4 {
            let tasks = LocalSet::new();
            tasks
                .run_until(async {
                    fixture.service.request_activation_check(CHAT);
                    let probe = fixture.probes.recv().await.unwrap();
                    match test {
                        0 => fixture.owns_execution.set(true),
                        1 => fixture.binding.borrow_mut().session_ordinal += 1,
                        _ => {}
                    }
                    probe.finish(if test == 2 { AT } else { LATER });
                })
                .await;
            tasks.await;
            fixture.owns_execution.set(false);
            assert_eq!(fixture.notices.borrow().len(), usize::from(test == 3));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn aborts_a_parked_probe_at_the_five_second_deadline() {
        let mut fixture = fixture().await;
        let tasks = LocalSet::new();
        tasks
            .run_until(async {
                fixture.service.request_activation_check(CHAT);
                let probe = fixture.probes.recv().await.unwrap();
                tokio::time::advance(PROBE_TIMEOUT - Duration::from_millis(1)).await;
                assert!(!probe.cancellation.is_cancelled());
                tokio::time::advance(Duration::from_millis(1)).await;
                probe.cancellation.cancelled().await;
                assert!(probe.answer.is_closed());
            })
            .await;
        tasks.await;
        assert!(fixture.notices.borrow().is_empty());
        assert!(fixture.service.0.pending.borrow().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn tlv5_test_07_repeated_native_probe_deadlines_release_their_attempts() {
        let mut f = fixture().await;
        let tasks = LocalSet::new();
        let half = PROBE_TIMEOUT / 2;
        tasks
            .run_until(async {
                let current = || Rc::downgrade(f.service.0.pending.borrow().get(CHAT).unwrap());
                for _ in 0..16 {
                    f.service.request_activation_check(CHAT);
                    let mut prior = f.probes.recv().await.unwrap();
                    let retired = current();

                    tokio::time::advance(half).await;
                    f.binding.borrow_mut().provider_ordinal += 1;
                    f.service.request_activation_check(CHAT);
                    prior.cancellation.cancelled().await;
                    let mut successor = f.probes.recv().await.unwrap();
                    let expired = current();
                    let due = Instant::now() + PROBE_TIMEOUT;
                    prior.answer.closed().await;
                    assert!(retired.upgrade().is_none());

                    tokio::time::advance(half).await;
                    assert!(!successor.cancellation.is_cancelled());
                    assert_eq!(f.service.0.pending.borrow().len(), 1);

                    tokio::time::advance(half).await;
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        successor.cancellation.cancelled(),
                    )
                    .await
                    .expect("the current probe must retire at its own deadline");
                    successor.answer.closed().await;
                    assert_eq!(Instant::now(), due);
                    assert!(expired.upgrade().is_none());
                    assert!(f.service.0.pending.borrow().is_empty());
                }
            })
            .await;
        tasks.await;
        assert!(f.notices.borrow().is_empty());
    }

    #[test]
    fn native_session_values_ignore_object_key_order_but_distinguish_negative_zero() {
        let value = garcon_js::json::parse(r#"{"id":"fixture","args":[-0,2]}"#).unwrap();
        let reordered = garcon_js::json::parse(r#"{"args":[-0,2],"id":"fixture"}"#).unwrap();
        let changed = garcon_js::json::parse(r#"{"args":[0,2],"id":"fixture"}"#).unwrap();
        assert!(equal_json(&value, &reordered));
        assert!(!equal_json(&value, &changed));
    }
}
