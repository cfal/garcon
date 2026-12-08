//! Composes pull request reviews and Telegram attention beside the chat
//! surface: what `server.ts` adds to the command service and the browser
//! event wiring for the two features.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{keyed_lock::KeyedLock, subscription::Subscription, tracked_tasks::TrackedTasks};
use garcon_chats::{
    chat_id_allocator::ChatIdAllocator, metadata_store::MetadataIndex, store::ChatRegistry,
};
use garcon_contract::ws_revision_invalidations::PullRequestReviewsInvalidatedMessage;
use garcon_execution::{
    generation_config_source::AgentGenerationSource, listener_dispatch::ListenerWork,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        app_settings::create_app_settings_routes,
        pull_request_reviews_worker::create_pull_request_review_routes,
        telegram::{TelegramRouteServices, create_telegram_routes},
    },
    ws::{BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_stores::{
    api_providers::store::ApiProviderStore, settings::SettingsStore,
    telegram_settings_store::TelegramSettingsStore,
};

use crate::{
    attention_tracker::{AttentionTracker, WorkspaceAttentionHost},
    execution::ExecutionHandles,
    pull_request_reviews::{
        commands::WorkspaceReviewCommands,
        host::WorkspaceReviewHost,
        scanner_worker::ArchiveReviewChat,
        setup_worker::{
            PreparedPullRequestReviews, PullRequestReviewsDeps, PullRequestReviewsRuntime,
        },
    },
    remote_settings::WorkspaceSettings,
    search::settings_coordinator::TranscriptSearchSettingsCoordinator,
    telegram::TelegramNotifier,
};

mod settings_broadcast;
use settings_broadcast::SettingsBroadcast;

pub struct WorkspaceFeaturesOptions<'a> {
    pub prepared_reviews: PreparedPullRequestReviews,
    pub execution: &'a ExecutionHandles,
    pub registry: Rc<ChatRegistry>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub sockets: Rc<BrowserSockets>,
    /// The Telegram settings file. The shell opens it once, before readiness,
    /// and the features own it for the controller's lifetime.
    pub telegram: Rc<TelegramSettingsStore>,
    pub providers: Rc<ApiProviderStore>,
    pub clock: Rc<dyn Clock>,
    pub project_base_path: String,
    pub search_settings: Rc<TranscriptSearchSettingsCoordinator>,
    #[cfg(test)]
    pub telegram_transport: Option<crate::telegram::ScriptedTransport>,
}

pub struct WorkspaceFeatures {
    reviews: Rc<PullRequestReviewsRuntime>,
    telegram_requests: TrackedTasks,
    telegram_writes: tokio_util::task::TaskTracker,
    telegram_persistence: garcon_base::persistence::Persistence,
    observers: Observers,
    routes: RouteMap<Route>,
}

struct Observers {
    reviews: Option<Subscription>,
    tracker: Rc<AttentionTracker>,
    settings_broadcast: SettingsBroadcast,
}

pub fn compose_workspace_features(
    options: WorkspaceFeaturesOptions<'_>,
) -> ExecutorResult<WorkspaceFeatures> {
    let WorkspaceFeaturesOptions {
        prepared_reviews,
        execution,
        registry,
        chat_ids,
        settings,
        metadata,
        sockets,
        telegram,
        providers,
        clock,
        project_base_path,
        search_settings,
        #[cfg(test)]
        telegram_transport,
    } = options;
    let reviews = Rc::new(PullRequestReviewsRuntime::bind(
        prepared_reviews,
        PullRequestReviewsDeps {
            executors: execution.runtime.manager.clone(),
            host: Rc::new(WorkspaceReviewHost {
                directory: execution.runtime.directory.clone(),
                chats: registry.clone(),
                providers: Some(providers),
            }),
            commands: Rc::new(WorkspaceReviewCommands {
                start: execution.start_commands.clone(),
                session: execution.session_commands.clone(),
                chat_ids,
                chats: registry.clone(),
                settings: settings.clone(),
                cancel_handoff: Rc::new({
                    let handoffs = execution.handoffs.clone();
                    move |chat_id| handoffs.cancel_preparation(chat_id)
                }),
            }),
            turns: execution.runtime.command_ledger.clone(),
            archive: Rc::new(WorkspaceReviewArchive {
                settings: settings.clone(),
                registry: registry.clone(),
                chat_mutation_lock: execution.start_commands.support.chat_mutation_lock.clone(),
            }),
            retain_executor_references: Some(execution.runtime.manager.retain_references()),
            on_invalidated: invalidated(&sockets),
            clock,
        },
    ));
    // Reviews are unavailable while their storage is, so a failed read is not a failed commit.
    let off_transcript = execution
        .runtime
        .registry
        .subscribe_transcript_commits(Rc::new({
            let reviews = Rc::downgrade(&reviews);
            move |event| {
                if let Some(reviews) = reviews.upgrade() {
                    let _ = reviews.handle_transcript_commit(event);
                }
                ListenerWork::Synchronous(Ok(()))
            }
        }));
    #[cfg(not(test))]
    let notifier = TelegramNotifier::new(telegram.bot_token());
    #[cfg(test)]
    let notifier = match telegram_transport {
        Some(transport) => {
            TelegramNotifier::with_scripted_transport(telegram.bot_token(), transport)
        }
        None => TelegramNotifier::new(telegram.bot_token()),
    };
    let notifier = Rc::new(notifier);
    let tracker = AttentionTracker::attach(
        WorkspaceAttentionHost {
            settings: settings.clone(),
            telegram_settings: telegram.clone(),
            chats: registry.clone(),
            metadata,
            agents: execution.runtime.directory.clone(),
        },
        notifier.clone(),
        &execution.runtime.registry,
        &execution.runtime.coordinator,
    );
    let remote_settings = Rc::new(WorkspaceSettings {
        settings: settings.clone(),
        telegram: telegram.clone(),
        project_base_path,
        discovery: Rc::new(AgentGenerationSource {
            directory: execution.runtime.directory.clone(),
            catalog: execution.runtime.catalog.clone(),
        }),
        directory: execution.runtime.directory.clone(),
        search: search_settings,
    });
    let settings_broadcast = SettingsBroadcast::attach(
        &settings,
        &telegram,
        &notifier,
        remote_settings.clone(),
        Rc::new({
            let sockets = Rc::downgrade(&sockets);
            move |payload| {
                if let Some(sockets) = sockets.upgrade() {
                    sockets.publish(CHAT_TOPIC, &payload.into());
                }
            }
        }),
    );
    registry.set_removal_preparer(Rc::new({
        let reviews = Rc::downgrade(&reviews);
        move |chat| {
            let reviews = reviews.clone();
            Box::pin(async move {
                reviews
                    .upgrade()?
                    .prepare_chat_removal(chat.to_string())
                    .await
            })
        }
    }));
    let observers = Observers {
        reviews: Some(off_transcript),
        tracker,
        settings_broadcast,
    };
    let telegram_requests = TrackedTasks::default();
    let telegram_writes = tokio_util::task::TaskTracker::new();
    let telegram_persistence = telegram.persistence();
    let routes = compose_routes([
        &create_pull_request_review_routes(reviews.clone()),
        &create_app_settings_routes(settings.clone(), remote_settings.clone()),
        &create_telegram_routes(TelegramRouteServices {
            delivery: notifier.clone(),
            telegram,
            settings,
            remote_settings,
            requests: telegram_requests.clone(),
            writes: telegram_writes.clone(),
        }),
    ])?;
    Ok(WorkspaceFeatures {
        reviews,
        telegram_requests,
        telegram_writes,
        telegram_persistence,
        observers,
        routes,
    })
}

// `archiveChat`: under the chat's own mutation lock, and only for a chat that
// is not archived yet. The store refuses a chat the registry no longer holds
// without failing, so the archival still counts as done.
struct WorkspaceReviewArchive {
    settings: Rc<SettingsStore>,
    registry: Rc<ChatRegistry>,
    chat_mutation_lock: Rc<KeyedLock>,
}

#[async_trait(?Send)]
impl ArchiveReviewChat for WorkspaceReviewArchive {
    async fn archive_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        let (settings, registry) = (&self.settings, &self.registry);
        self.chat_mutation_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async move {
                    if !settings.is_archived(chat_id) {
                        let registry = registry.clone();
                        settings
                            .set_archived(chat_id.to_owned(), true, move |id| registry.has_chat(id))
                            .await?;
                    }
                    Ok(())
                },
                None,
            )
            .await?
    }
}

// The review service coalesces these into one message per turn of the event loop.
fn invalidated(sockets: &Rc<BrowserSockets>) -> Rc<dyn Fn(u64) -> ExecutorResult<()>> {
    let sockets = Rc::downgrade(sockets);
    Rc::new(move |revision| {
        if let Some(sockets) = sockets.upgrade() {
            let payload = serde_json::to_vec(&PullRequestReviewsInvalidatedMessage::new(revision))?;
            sockets.publish(CHAT_TOPIC, &payload.into());
        }
        Ok(())
    })
}

impl WorkspaceFeatures {
    // Review chats start only after the controller's terminal consumers are installed.
    pub fn start(&self) -> ExecutorResult<()> {
        self.reviews.start()
    }

    pub fn stop(&mut self) {
        self.observers.reviews.take();
        self.observers.tracker.stop();
        self.observers.settings_broadcast.stop();
        self.reviews.stop();
    }

    // Ends the requests still reading Telegram, then drains the writes they
    // admitted. A cancelled request is never polled again, so it admits none.
    pub(crate) async fn drain_telegram_routes(&self) {
        self.telegram_requests.close();
        self.telegram_requests.cancel();
        self.telegram_requests.wait().await;
        self.telegram_writes.close();
        self.telegram_writes.wait().await;
    }

    pub(crate) fn telegram_persistence(&self) -> garcon_base::persistence::Persistence {
        self.telegram_persistence.clone()
    }

    pub async fn close(&self) {
        self.observers.tracker.cancel_pending();
        self.observers.settings_broadcast.cancel_pending();
        self.reviews.close().await;
    }

    pub fn reviews(&self) -> Rc<PullRequestReviewsRuntime> {
        self.reviews.clone()
    }

    pub fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }
}

impl Drop for WorkspaceFeatures {
    fn drop(&mut self) {
        self.stop();
        self.observers.tracker.cancel_pending();
        self.observers.settings_broadcast.cancel_pending();
        self.reviews.close_blocking();
    }
}
