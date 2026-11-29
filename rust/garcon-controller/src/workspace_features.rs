//! Composes pull request reviews and Telegram attention beside the chat
//! surface: what `server.ts` adds to the command service and the browser
//! event wiring for the two features.

use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_chats::{
    chat_id_allocator::ChatIdAllocator,
    metadata_store::MetadataIndex,
    store::{ChatRegistry, RegistryEvent},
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
        pull_request_reviews::create_pull_request_review_routes,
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
        scanner::ArchiveReviewChat,
        setup::{PullRequestReviewHandle, PullRequestReviewsDeps, PullRequestReviewsRuntime},
    },
    remote_settings::WorkspaceSettings,
    search::settings_coordinator::TranscriptSearchSettingsCoordinator,
    telegram::TelegramNotifier,
};

mod settings_broadcast;
use settings_broadcast::SettingsBroadcast;

pub struct WorkspaceFeaturesOptions<'a> {
    pub workspace: &'a Path,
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
    pub review_handle: PullRequestReviewHandle,
    pub project_base_path: String,
    pub search_settings: Rc<TranscriptSearchSettingsCoordinator>,
}

pub struct WorkspaceFeatures {
    _review_subscriptions: [Subscription; 2],
    reviews: Rc<PullRequestReviewsRuntime>,
    notifier: Rc<TelegramNotifier>,
    // Held for the controller's lifetime: it owns the listeners it attached.
    _tracker: Rc<AttentionTracker>,
    _settings_broadcast: Rc<SettingsBroadcast>,
    routes: RouteMap<Route>,
}

pub fn compose_workspace_features(
    options: WorkspaceFeaturesOptions<'_>,
) -> ExecutorResult<WorkspaceFeatures> {
    let WorkspaceFeaturesOptions {
        workspace,
        execution,
        registry,
        chat_ids,
        settings,
        metadata,
        sockets,
        telegram,
        providers,
        clock,
        review_handle,
        project_base_path,
        search_settings,
    } = options;
    let reviews = Rc::new(PullRequestReviewsRuntime::initialize(
        workspace,
        PullRequestReviewsDeps {
            executors: execution.manager.clone(),
            host: Rc::new(WorkspaceReviewHost {
                directory: execution.directory.clone(),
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
            turns: execution.command_ledger.clone(),
            archive: Rc::new(WorkspaceReviewArchive {
                settings: settings.clone(),
                registry: registry.clone(),
                chat_mutation_lock: execution.start_commands.support.chat_mutation_lock.clone(),
            }),
            retain_executor_references: Some(execution.manager.retain_references()),
            on_invalidated: invalidated(&sockets),
            clock,
        },
    ));
    review_handle.bind(reviews.clone());
    // Reviews are unavailable while their storage is, so a failed read is not a failed commit.
    let review_transcript = execution.registry.subscribe_transcript_commits(Rc::new({
        let reviews = Rc::downgrade(&reviews);
        move |event| {
            if let Some(reviews) = reviews.upgrade() {
                let _ = reviews.handle_transcript_commit(event);
            }
            ListenerWork::Synchronous(Ok(()))
        }
    }));
    let notifier = Rc::new(TelegramNotifier::new(telegram.bot_token()));
    let tracker = AttentionTracker::attach(
        WorkspaceAttentionHost {
            settings: settings.clone(),
            telegram_settings: telegram.clone(),
            chats: registry.clone(),
            metadata,
            agents: execution.directory.clone(),
        },
        notifier.clone(),
        &execution.registry,
        &execution.coordinator,
    );
    let remote_settings = Rc::new(WorkspaceSettings {
        settings: settings.clone(),
        telegram: telegram.clone(),
        project_base_path,
        discovery: Rc::new(AgentGenerationSource {
            directory: execution.directory.clone(),
            catalog: execution.catalog.clone(),
        }),
        directory: execution.directory.clone(),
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
    // The original settles a review's chat removal in a background task, so a
    // failed read is logged and never fails the removal itself.
    let review_removal = registry.subscribe(Rc::new({
        let reviews = Rc::downgrade(&reviews);
        move |event| {
            if let RegistryEvent::ChatRemoved(chat, _) = event
                && let Some(reviews) = reviews.upgrade()
                && let Err(error) = reviews.handle_chat_removed(chat)
            {
                create_logger("pull-request-reviews")
                    .warn(&format!("Review chat removal failed: {error}"));
            }
            Ok(())
        }
    }));
    let routes = compose_routes([
        &create_pull_request_review_routes(reviews.clone()),
        &create_app_settings_routes(settings.clone(), remote_settings.clone()),
        &create_telegram_routes(TelegramRouteServices {
            delivery: notifier.clone(),
            telegram,
            settings,
            remote_settings,
        }),
    ])?;
    Ok(WorkspaceFeatures {
        _review_subscriptions: [review_transcript, review_removal],
        reviews,
        notifier,
        _tracker: tracker,
        _settings_broadcast: settings_broadcast,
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

    pub fn stop(&self) {
        self.reviews.stop();
    }

    pub fn close(&self) {
        self.reviews.close();
    }

    pub fn reviews(&self) -> Rc<PullRequestReviewsRuntime> {
        self.reviews.clone()
    }

    pub fn notifier(&self) -> Rc<TelegramNotifier> {
        self.notifier.clone()
    }

    pub fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }
}
