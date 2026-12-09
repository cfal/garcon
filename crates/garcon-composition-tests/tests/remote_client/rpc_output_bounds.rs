//! Native counterparts to legacy/server/remote/transport/__tests__/rpc-output-bounds.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, poll, stream};
use garcon_agents_common::execution::runtime_events::AgentRuntimeEvent;
use garcon_base::{executor_disconnect::as_agent_call_error, subscription::Subscription};
use garcon_contract::chat_types::ChatMessage;
use garcon_execution::producer_bindings::{
    LaunchSettledEvent, ProducerBindingEvents, ProducerBindingTarget, ProducerBindings,
    TranscriptProducerLease,
};
use garcon_interface::{
    errors::{AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    producer::{AgentProducerControlEvent, AgentProducerNotificationEvent, AgentRunFailureDetail},
    resources::{AgentInstanceCallOptions, ExecutorResult},
    services::{AgentSingleQuery, AgentSingleQueryRequest},
};
use garcon_ledger::producer_lease::ProducerLease;
use garcon_link::session_socket::SESSION_MESSAGE_BYTES;
use remote_faults::{
    AGENT, NativeProvider, StartPause, assert_unknown, assistant_row, chat, context,
    in_both_directions_with_provider, start, unbound_context,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Publications {
    failed: RefCell<Vec<String>>,
    errors: RefCell<Vec<String>>,
}

impl ProducerBindingEvents for Publications {
    fn on_error(&self, error: &(dyn std::error::Error + 'static)) {
        self.errors.borrow_mut().push(error.to_string());
    }
    fn on_publication_failed(
        &self,
        chat_id: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &AgentRunFailureDetail,
    ) -> ExecutorResult<()> {
        self.failed.borrow_mut().push(chat_id.into());
        Ok(())
    }
    fn on_publication_gap(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutorResult<bool> {
        Ok(false)
    }
    fn on_launch_settled(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &str,
        _: LaunchSettledEvent,
    ) -> ExecutorResult<()> {
        Ok(())
    }
    fn on_steerable(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &str,
    ) -> ExecutorResult<()> {
        Ok(())
    }
}

fn producer_target(integration: &AgentIntegration) -> ProducerBindingTarget {
    ProducerBindingTarget {
        agent_id: AGENT.into(),
        producers: integration.producers.clone(),
        read_scope: Rc::new({
            let producers = integration.producers.clone();
            move || producers.scope()
        }),
    }
}

remote_fault_test! {
async fn publication_failure_closes_its_lease_and_aborts_late_startup_only() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let old = fixture.controller.current().unwrap();
        let events = Rc::new(Publications::default());
        let bindings = Rc::new(ProducerBindings::new(events.clone(), || {
            uuid::Uuid::new_v4().to_string()
        }));
        let lease = ProducerLease::new(|_, _| Ok(()), |_| Ok(()));
        let healthy_lease = ProducerLease::new(|_, _| Ok(()), |_| Ok(()));
        let mut ctx = unbound_context(&integration, &fixture.project, &chat(&fixture.project).chat_id, "oversized-publication");
        ctx.producer_binding = bindings
            .bind(
                producer_target(&integration),
                &ctx.chat_id,
                lease.clone(),
                Default::default(),
            )
            .await
            .unwrap();
        let (entered, entry) = oneshot::channel();
        let (release, release_start) = oneshot::channel();
        native.start_pause.set(Some(StartPause {
            publish_session: false,
            entered,
            release: release_start,
        }));
        native.ignore_start_cancellation.set(true);
        let chat_id = ctx.chat_id.clone();
        let mut launch = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut launch).is_pending());
        entry.await.unwrap();
        let mut healthy = unbound_context(
            &integration,
            &fixture.project,
            "1783725911000000",
            "healthy",
        );
        healthy.producer_binding = bindings
            .bind(
                producer_target(&integration),
                &healthy.chat_id,
                healthy_lease.clone(),
                Default::default(),
            )
            .await
            .unwrap();
        let healthy = integration
            .execution
            .start(start(healthy), None)
            .await
            .unwrap();
        let mut closed = fixture.from_worker.observe("result", "producers.close");
        native.publish(
            0,
            AgentRuntimeEvent::Rows {
                rows: vec![assistant_row(&"x".repeat(SESSION_MESSAGE_BYTES + 1024))],
            },
        );
        closed.recv().await.unwrap();
        assert!(lease.closed());
        assert_eq!(*events.failed.borrow(), [chat_id]);
        assert_eq!(native.aborts.get(), 0);
        release.send(()).unwrap();
        let error = launch.await.unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().code,
            AgentIntegrationErrorCode::STALE_RESOURCE
        );
        assert_eq!(native.aborts.get(), 1);
        assert!(!healthy_lease.closed());
        assert!(integration.execution.abort(healthy, None).await.unwrap());
        assert_eq!(native.aborts.get(), 2);
        assert!(events.errors.borrow().is_empty());
        assert_eq!(fixture.controller.current().unwrap().id, old.id);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

#[derive(Default)]
struct History {
    rows: RefCell<Option<Vec<AgentImportedTranscriptRow>>>,
    keep_open: Cell<bool>,
    closed: Rc<Cell<usize>>,
    probe: Cell<Option<HistoryProbe>>,
}

struct HistoryProbe {
    entered: oneshot::Sender<CancellationToken>,
    finished: oneshot::Sender<()>,
}

struct MarkClosed(Rc<Cell<usize>>, Option<oneshot::Sender<()>>);

impl Drop for MarkClosed {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
        if let Some(finished) = self.1.take() {
            let _ = finished.send(());
        }
    }
}

impl AgentHistoryImport for History {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        let batch = self.rows.borrow_mut().take();
        if let Some(HistoryProbe { entered, finished }) = self.probe.take() {
            let closed = MarkClosed(self.closed.clone(), Some(finished));
            return stream::once(async move {
                let _closed = closed;
                entered.send(request.signal.clone()).unwrap();
                request.signal.cancelled().await;
                Err(garcon_base::errors::abort_error())
            })
            .boxed_local();
        }
        let keep_open = self.keep_open.get();
        let closed = MarkClosed(self.closed.clone(), None);
        stream::unfold(
            (batch, closed, request.signal),
            move |(batch, closed, signal)| async move {
                if let Some(rows) = batch {
                    return Some((Ok(rows), (None, closed, signal)));
                }
                if keep_open {
                    signal.cancelled().await;
                }
                None
            },
        )
        .boxed_local()
    }
}

fn history_row(text: &str) -> AgentImportedTranscriptRow {
    let row = assistant_row(text);
    AgentImportedTranscriptRow {
        message: row.message,
        provider_meta: None,
    }
}

fn install_history(
    _: garcon_interface::resources::AgentResourceScope,
    integration: &mut AgentIntegration,
) -> Rc<History> {
    let source = Rc::new(History::default());
    integration.native_history_import = Some(source.clone());
    source
}

remote_fault_test! {
async fn producer_and_history_envelopes_carry_a_depth_limit_transcript_row() {
    use garcon_contract::tool_result_message::ToolResultMessage;
    use garcon_interface::producer::AgentProducedRow;
    use garcon_js::json::{MAX_JSON_DEPTH, Opaque};
    use garcon_ledger::contracts::LedgerRowData;
    use remote_faults::turns::{Turns, start_options};

    in_both_directions_with_provider(
        |scope, integration| {
            (NativeProvider::install(scope.clone(), integration), install_history(scope, integration))
        },
        async |fixture, (native, source)| {
            let depth = MAX_JSON_DEPTH - 2;
            let input = format!(
                "{}\"synthetic link leaf\"{}",
                r#"{"nested":"#.repeat(depth), "}".repeat(depth),
            );
            let message = ChatMessage::ToolResult(ToolResultMessage::new(
                "2026-01-01T00:00:00.000Z".into(), "synthetic-tool".into(),
                Opaque::parse(&input).unwrap(), false, None,
            ));
            let check_leaf = |message: &ChatMessage| {
                let ChatMessage::ToolResult(result) = message else { panic!("expected tool result"); };
                let mut node = result.content.as_value();
                for _ in 0..depth {
                    node = &node["nested"];
                }
                assert_eq!(node, "synthetic link leaf");
            };

            let turns = Turns::new(fixture).await;
            turns.start(start_options()).await.unwrap();
            native.publish(0, AgentRuntimeEvent::Rows {
                rows: vec![AgentProducedRow { message: message.clone(), provider_meta: None }],
            });
            native.end(0, turns.run_id());
            turns.wait_for_ends(1).await;
            let committed = turns.rows().await;
            let row = committed.iter().find_map(|row| match row {
                LedgerRowData::ProviderRow { message } => Some(message),
                _ => None,
            }).expect("the depth-limit publication committed");
            check_leaf(row);
            turns.drain_commits().await;

            source.rows.replace(Some(vec![AgentImportedTranscriptRow { message, provider_meta: None }]));
            let integration = fixture.integration().await;
            let history = integration.native_history_import.as_ref().unwrap();
            let mut pages = history.load(
                AgentHistoryImportRequest { chat: chat(&fixture.project), signal: CancellationToken::new() },
                None,
            );
            let result = pages.next().await.unwrap().unwrap();
            let [row] = result.as_slice() else { panic!("expected one imported row"); };
            check_leaf(&row.message);
            assert!(pages.next().await.is_none());
        }
    ).await;
}
}

// Mirrors legacy/server/remote/__tests__/resource-lifecycle.test.ts.
remote_fault_test! {
async fn cancelling_history_reaches_and_closes_the_worker_reader() {
    in_both_directions_with_provider(install_history, async |fixture, source| {
        let integration = fixture.integration().await;
        let history = integration.native_history_import.as_ref().unwrap();
        let (entered, reading) = oneshot::channel();
        let (finished, closed) = oneshot::channel();
        source.probe.set(Some(HistoryProbe { entered, finished }));
        let caller = CancellationToken::new();
        let mut requests = fixture.from_controller.observe("request", "history.next");
        let mut rows = history.load(
            AgentHistoryImportRequest {
                chat: chat(&fixture.project),
                signal: caller.clone(),
            },
            None,
        );
        let mut next = Box::pin(rows.next());
        let worker = tokio::select! {
            result = &mut next => panic!("reader finished before cancellation: {result:?}"),
            worker = async {
                remote_faults::mark("waiting for the provider to begin reading history");
                let worker = reading.await.unwrap();
                for page in 0..4 {
                    assert_eq!(requests.recv().await.unwrap().body["request"]["page"].as_f64(), Some(f64::from(page)));
                }
                worker
            } => worker,
        };
        assert!(!worker.is_cancelled());
        caller.cancel();
        remote_faults::mark("waiting for the caller's cancellation result");
        assert_unknown(next.await.unwrap().unwrap_err().as_ref());
        remote_faults::mark("waiting for cancellation to reach the worker history reader");
        worker.cancelled().await;
        remote_faults::mark("waiting for the worker history reader to close");
        closed.await.unwrap();
        assert_eq!(source.closed.get(), 1);
        assert!(requests.try_recv().is_err());
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

remote_fault_test! {
async fn history_admits_four_pages_before_the_first_reply_and_yields_in_order() {
    in_both_directions_with_provider(install_history, async |fixture, source| {
        let integration = fixture.integration().await;
        let history = integration.native_history_import.as_ref().unwrap();
        let expected: Vec<_> = (0..10).map(|n| format!("page {n}:{}", "x".repeat(600 * 1024))).collect();
        source.rows.replace(Some(expected.iter().map(|text| history_row(text)).collect()));
        let mut requests = fixture.from_controller.observe("request", "history.next");
        let mut replies = fixture.from_worker.hold("result", "history.next");
        let mut pages = history.load(AgentHistoryImportRequest { chat: chat(&fixture.project), signal: CancellationToken::new() }, None);
        let loading = async {
            let mut contents = Vec::new();
            while let Some(page) = pages.next().await {
                for row in page.unwrap() {
                    let ChatMessage::Assistant(message) = row.message else { panic!("expected assistant history"); };
                    contents.push(message.content);
                }
            }
            contents
        };
        tokio::pin!(loading);
        let held = async {
            let mut frames = Vec::new();
            for page in 0..4 {
                assert_eq!(requests.recv().await.unwrap().body["request"]["page"].as_f64(), Some(f64::from(page)));
                frames.push(replies.recv().await.unwrap());
            }
            assert!(requests.try_recv().is_err());
            frames
        };
        tokio::select! {
            early = &mut loading => panic!("history returned {} rows before any page was released", early.len()),
            frames = held => {
                drop(replies);
                for reply in frames.into_iter().rev() {
                    reply.release();
                }
            }
        }
        assert_eq!(loading.await, expected);
        assert_eq!(source.closed.get(), 1);
    })
    .await;
}
}

remote_fault_test! {
async fn large_history_is_paged_and_an_oversized_row_closes_only_its_reader() {
    in_both_directions_with_provider(install_history, async |fixture, source| {
        let integration = fixture.integration().await;
        let ctx = context(&integration, &fixture.project, "unrelated").await;
        let (entered, entry) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        fixture.provider.launch_pause.set(Some((entered, wait)));
        let mut unrelated = Box::pin(integration.execution.start(start(ctx), None));
        assert!(poll!(&mut unrelated).is_pending());
        entry.await.unwrap();
        let old = fixture.controller.current().unwrap();
        let history = integration.native_history_import.as_ref().unwrap();
        let request = || AgentHistoryImportRequest {
            chat: chat(&fixture.project),
            signal: CancellationToken::new(),
        };
        source
            .rows
            .replace(Some(vec![history_row(&"x".repeat(64 * 1024)); 272]));
        let mut page_count = 0;
        let mut row_count = 0;
        let mut pages = history.load(request(), None);
        while let Some(page) = pages.next().await {
            let page = page.unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() < 1024 * 1024);
            page_count += 1;
            row_count += page.len();
        }
        assert_eq!(row_count, 272);
        assert!(page_count > 1);
        let escaped = "\"".repeat(5 * 1024 * 1024);
        source.rows.replace(Some(vec![history_row(&escaped)]));
        let mut pages = history.load(request(), None);
        let page = pages.next().await.unwrap().unwrap();
        assert_eq!(page.len(), 1);
        let ChatMessage::Assistant(message) = &page[0].message else {
            panic!("expected escaped assistant message");
        };
        assert_eq!(message.content, escaped);
        assert!(pages.next().await.is_none());
        let previous = source.closed.get();
        source.keep_open.set(true);
        source.rows.replace(Some(vec![history_row(
            &"x".repeat(SESSION_MESSAGE_BYTES + 1024),
        )]));
        let mut pages = history.load(request(), None);
        let error = pages.next().await.unwrap().unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            AgentDeliveryOutcome::Rejected
        );
        assert_eq!(source.closed.get(), previous + 1);
        assert!(poll!(&mut unrelated).is_pending());
        release.send(()).unwrap();
        unrelated.await.unwrap();
        assert_eq!(fixture.controller.current().unwrap().id, old.id);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

struct OversizedQuery;

#[async_trait(?Send)]
impl AgentSingleQuery for OversizedQuery {
    async fn run(&self, _: AgentSingleQueryRequest) -> ExecutorResult<String> {
        Ok("x".repeat(SESSION_MESSAGE_BYTES + 1024))
    }
    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

remote_fault_test! {
async fn oversized_replies_and_publications_leave_other_execution_available() {
    in_both_directions_with_provider(
        |scope, integration| {
            integration.single_query = Some(Rc::new(OversizedQuery));
            NativeProvider::install(scope, integration)
        },
        async |fixture, native| {
            let integration = fixture.integration().await;
            let ctx =
                context(&integration, &fixture.project, "oversized-query-and-output").await;
            let binding = ctx.producer_binding.clone();
            integration
                .execution
                .start(start(ctx.clone()), None)
                .await
                .unwrap();
            let (send, mut received) = mpsc::unbounded_channel();
            let _subscription =
                Subscription::new(integration.producers.subscribe(Rc::new(move |note| {
                    if note.binding == binding {
                        send.send(note.event).unwrap();
                    }
                    Ok(())
                })));
            let old = fixture.controller.current().unwrap();
            let error = integration
                .single_query
                .as_ref()
                .unwrap()
                .run(AgentSingleQueryRequest {
                    prompt: "synthetic".into(),
                    model: ctx.model,
                    thinking_mode: ctx.thinking_mode,
                    settings: ctx.settings,
                    endpoint: None,
                    signal: Default::default(),
                    timeout_ms: None,
                })
                .await
                .unwrap_err();
            assert_unknown(error.as_ref());
            native.publish(
                0,
                AgentRuntimeEvent::Rows {
                    rows: vec![assistant_row(&"x".repeat(SESSION_MESSAGE_BYTES + 1024))],
                },
            );
            assert!(matches!(
                received.recv().await.unwrap(),
                AgentProducerNotificationEvent::Control(
                    AgentProducerControlEvent::PublicationFailed { .. }
                )
            ));
            native.end(0, ctx.run_id);
            let next = context(&integration, &fixture.project, "unrelated").await;
            integration
                .execution
                .start(start(next), None)
                .await
                .unwrap();
            assert!(received.try_recv().is_err());
            assert_eq!(fixture.controller.current().unwrap().id, old.id);
            assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        },
    )
    .await;
}
}
