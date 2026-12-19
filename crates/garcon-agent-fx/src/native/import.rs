use std::error::Error;

use futures::{StreamExt, TryStreamExt, stream};
use garcon_agents_common::execution::admission::check_signal;
use garcon_base::event_loop::EventLoopSteps;
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    resources::{AgentInstanceCallOptions, ExecutorResult},
};
use garcon_js::{Clock, SystemClock, to_iso_string};
use tokio_util::sync::CancellationToken;

use crate::{
    FxNativeContext,
    converter::FxHistoryReplay,
    native::binding::{FxBindingProblem, FxNativeSessionCodec, binding_failure},
};

use super::{history::FxHistoryProblem, reader::FxHistoryReader, spool::FxHistorySpool};

pub(crate) struct FxHistoryImport {
    context: FxNativeContext,
}

impl FxHistoryImport {
    pub(crate) fn new(context: FxNativeContext) -> Self {
        Self { context }
    }
}

impl AgentHistoryImport for FxHistoryImport {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        let context = self.context.clone();
        stream::once(async move {
            let replay = prepare(context, request).await?;
            Ok::<_, Box<dyn Error>>(replay_stream(replay))
        })
        .try_flatten()
        .boxed_local()
    }
}

fn replay_stream(
    replay: FxReplay,
) -> impl futures::Stream<Item = ExecutorResult<Vec<AgentImportedTranscriptRow>>> {
    stream::try_unfold(replay, |mut replay| async move {
        match replay.advance().await {
            Ok(Some(rows)) => Ok(Some((rows, replay))),
            Ok(None) => Ok(None),
            Err(error) => {
                let _ = replay.close_spool().await;
                Err(error)
            }
        }
    })
}

async fn prepare(
    context: FxNativeContext,
    request: AgentHistoryImportRequest,
) -> ExecutorResult<FxReplay> {
    check_signal(Some(&request.signal))?;
    let binding = FxNativeSessionCodec::resolve(&request.chat).map_err(binding_failure)?;
    let Some(binding) = binding else {
        return Err(binding_failure(FxBindingProblem::Absent));
    };
    let shutdown = context.runtime.shutdown_scope();
    let mut spool = FxHistorySpool::create(context.storage.as_ref(), &shutdown).await?;
    let read = async {
        context
            .runtime
            .release_idle_session(&request.chat.chat_id, &binding.session_id, &request.signal)
            .await
            .map_err(release_failure)?;
        check_signal(Some(&request.signal))?;
        let reader =
            FxHistoryReader::connect(&context, &request.chat.project_path, &request.signal).await?;
        reader
            .read_and_close(
                &binding.session_id,
                &request.chat.project_path,
                &mut spool,
                &request.signal,
            )
            .await
    }
    .await;
    if let Err(error) = read {
        let _ = spool.close().await;
        return Err(error);
    }
    Ok(FxReplay {
        spool: Some(spool),
        replay: FxHistoryReplay::new(&binding.session_id),
        session_id: binding.session_id,
        signal: request.signal,
        shutdown: shutdown.signal(),
        timestamp: to_iso_string(SystemClock.now_ms())?,
        steps: EventLoopSteps::new("fx-history-replay"),
    })
}

fn release_failure(error: Box<dyn Error>) -> Box<dyn Error> {
    if error
        .downcast_ref::<AgentIntegrationError>()
        .is_some_and(|error| error.code == AgentIntegrationErrorCode::SESSION_BUSY)
    {
        return FxHistoryProblem::Busy.into();
    }
    error
}

struct FxReplay {
    spool: Option<FxHistorySpool>,
    replay: FxHistoryReplay,
    session_id: String,
    signal: CancellationToken,
    shutdown: CancellationToken,
    timestamp: String,
    steps: EventLoopSteps,
}

impl FxReplay {
    fn check_open(&self) -> ExecutorResult<()> {
        check_signal(Some(&self.signal))?;
        check_signal(Some(&self.shutdown))
    }

    async fn advance(&mut self) -> ExecutorResult<Option<Vec<AgentImportedTranscriptRow>>> {
        loop {
            self.check_open()?;
            let Some(spool) = self.spool.as_mut() else {
                return Ok(None);
            };
            let Some(page) = spool.read_oldest(&self.session_id).await? else {
                let rows = imported_rows(self.replay.finish(&self.timestamp)?);
                self.close_spool().await?;
                self.check_open()?;
                return Ok((!rows.is_empty()).then_some(rows));
            };
            let mut rows = Vec::new();
            for update in page.updates {
                self.check_open()?;
                rows.extend(imported_rows(self.replay.push(&update, &self.timestamp)?));
                self.steps.next().await;
            }
            if page.continues {
                self.replay.expect_continuation();
            }
            if !rows.is_empty() {
                self.check_open()?;
                return Ok(Some(rows));
            }
        }
    }

    async fn close_spool(&mut self) -> ExecutorResult<()> {
        let Some(spool) = self.spool.take() else {
            return Ok(());
        };
        spool.close().await
    }
}

fn imported_rows(
    messages: Vec<garcon_contract::chat_types::ChatMessage>,
) -> Vec<AgentImportedTranscriptRow> {
    messages
        .into_iter()
        .map(|message| AgentImportedTranscriptRow {
            message,
            provider_meta: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_types::ChatMessage;
    use serde_json::{Map, Value};
    use tokio::fs;

    use super::*;
    use crate::native::fixtures::{self, Storage, page};

    fn update(kind: &str, id: &str, text: &str) -> Map<String, Value> {
        fixtures::update("synthetic-session", kind, id, text)
    }

    fn replay(spool: FxHistorySpool) -> FxReplay {
        FxReplay {
            spool: Some(spool),
            replay: FxHistoryReplay::new("synthetic-session"),
            session_id: "synthetic-session".to_owned(),
            signal: CancellationToken::new(),
            shutdown: CancellationToken::new(),
            timestamp: "2026-01-02T03:04:05.006Z".to_owned(),
            steps: EventLoopSteps::new("fx-history-replay-test"),
        }
    }

    async fn collect(replay: &mut FxReplay) -> ExecutorResult<Vec<AgentImportedTranscriptRow>> {
        let mut rows = Vec::new();
        while let Some(batch) = replay.advance().await? {
            rows.extend(batch);
        }
        Ok(rows)
    }

    #[tokio::test]
    async fn replays_pages_oldest_first_and_joins_a_split_user_through_one_converter() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage, &Default::default())
            .await
            .unwrap();
        spool
            .append(page(
                vec![
                    update("user_message_chunk", "new-generated", "-joined"),
                    update("agent_message_chunk", "answer", "newest answer"),
                ],
                false,
            ))
            .await
            .unwrap();
        spool
            .append(page(
                vec![update("user_message_chunk", "old-generated", "same")],
                true,
            ))
            .await
            .unwrap();
        spool
            .append(page(
                vec![update("user_message_chunk", "first", "first prompt")],
                false,
            ))
            .await
            .unwrap();
        let rows = collect(&mut replay(spool)).await.unwrap();

        assert_eq!(rows.len(), 3);
        assert!(
            matches!(&rows[0].message, ChatMessage::User(user) if user.content == "first prompt")
        );
        assert!(
            matches!(&rows[1].message, ChatMessage::User(user) if user.content == "same-joined")
        );
        assert!(
            matches!(&rows[2].message, ChatMessage::Assistant(answer) if answer.content == "newest answer")
        );
        assert!(rows.iter().all(|row| row.provider_meta.is_none()));
    }

    #[tokio::test]
    async fn a_verified_empty_history_finishes_empty_and_cleans_the_spool() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage, &Default::default())
            .await
            .unwrap();
        spool.append(page(vec![], false)).await.unwrap();
        let operation = root.path().join("fx-history-spool");
        let rows = collect(&mut replay(spool)).await.unwrap();
        assert!(rows.is_empty());
        assert!(
            fs::read_dir(operation)
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn shutdown_aborts_an_active_replay_before_it_publishes_another_batch() {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let shutdown = garcon_agents_acp::shutdown::AcpShutdown::default();
        let mut spool = FxHistorySpool::create(&storage, &shutdown).await.unwrap();
        for id in ["newest", "older", "oldest"] {
            spool
                .append(page(vec![update("user_message_chunk", id, id)], false))
                .await
                .unwrap();
        }
        let stream = replay_stream(FxReplay {
            shutdown: shutdown.signal(),
            ..replay(spool)
        });
        tokio::pin!(stream);
        assert!(!stream.try_next().await.unwrap().unwrap().is_empty());
        shutdown.signal().cancel();
        let error = stream.try_next().await.unwrap_err();
        assert!(garcon_interface::diagnostics::is_abort_error(
            error.as_ref()
        ));
        assert!(
            fs::read_dir(root.path().join("fx-history-spool"))
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn shutdown_drains_cleanup_of_a_dropped_replay_stream() {
        use garcon_agents_acp::{
            agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
            policy::AcpAgentPolicy,
        };
        let runtime = AcpAgentRuntime::new(
            AcpAgentPolicy::new("synthetic", "synthetic-agent"),
            AcpAgentRuntimeOptions {
                converter: std::rc::Rc::new(crate::converter::FxAcpEventConverter::default()),
                create_transport: None,
                logger: None,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: None,
                new_permission_id: None,
            },
        );
        let root = tempfile::tempdir().unwrap();
        let storage = Storage(root.path().to_string_lossy().into_owned());
        let mut spool = FxHistorySpool::create(&storage, &runtime.shutdown_scope())
            .await
            .unwrap();
        for index in 0..32 {
            spool
                .append(page(
                    vec![update(
                        "user_message_chunk",
                        "message",
                        &format!("update {index}"),
                    )],
                    false,
                ))
                .await
                .unwrap();
        }
        let stream = replay_stream(replay(spool));
        let stopped = runtime.shutdown();
        tokio::pin!(stopped);
        assert!(futures::poll!(stopped.as_mut()).is_pending());
        drop(stream);
        tokio::time::timeout(std::time::Duration::from_secs(5), stopped)
            .await
            .unwrap()
            .unwrap();
        let operation = root.path().join("fx-history-spool");
        assert!(
            fs::read_dir(operation)
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn cancellation_and_a_broken_continuation_fail_without_completing_replay() {
        for cancelled in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let storage = Storage(root.path().to_string_lossy().into_owned());
            let mut spool = FxHistorySpool::create(&storage, &Default::default())
                .await
                .unwrap();
            spool
                .append(page(
                    vec![update("agent_message_chunk", "answer", "not a user")],
                    false,
                ))
                .await
                .unwrap();
            spool
                .append(page(vec![update("user_message_chunk", "cut", "cut")], true))
                .await
                .unwrap();
            let signal = CancellationToken::new();
            if cancelled {
                signal.cancel();
            }
            let mut replay = FxReplay {
                signal,
                ..replay(spool)
            };
            let error = collect(&mut replay).await.unwrap_err();
            if cancelled {
                assert_eq!(error.to_string(), "The operation was aborted.");
            } else {
                assert!(error.to_string().contains("continuation"));
            }
            replay.close_spool().await.unwrap();
            let operation = root.path().join("fx-history-spool");
            assert!(
                fs::read_dir(operation)
                    .await
                    .unwrap()
                    .next_entry()
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}
