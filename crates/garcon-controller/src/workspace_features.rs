use std::rc::Rc;

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_chats::{metadata_store::MetadataIndex, store::ChatRegistry};
use garcon_execution::generation_config_source::AgentGenerationSource;
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        app_settings::create_app_settings_routes,
        telegram::{TelegramRouteServices, create_telegram_routes},
    },
    ws::{BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::{settings::SettingsStore, telegram_settings_store::TelegramSettingsStore};

use crate::{
    attention_tracker::{AttentionTracker, WorkspaceAttentionHost},
    execution::ExecutionHandles,
    remote_settings::WorkspaceSettings,
    search::settings_coordinator::TranscriptSearchSettingsCoordinator,
    telegram::TelegramNotifier,
};

mod settings_broadcast;
use settings_broadcast::SettingsBroadcast;

pub(crate) struct WorkspaceFeaturesOptions<'a> {
    pub execution: &'a ExecutionHandles,
    pub approvals: &'a Rc<crate::script_permissions::broker::ScriptApprovalBroker>,
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub sockets: Rc<BrowserSockets>,
    pub telegram: Rc<TelegramSettingsStore>,
    pub project_base_path: String,
    pub search_settings: Rc<TranscriptSearchSettingsCoordinator>,
    pub telegram_transport: Option<crate::telegram::TelegramTransport>,
}

pub(crate) struct WorkspaceFeatures {
    telegram_requests: TrackedTasks,
    telegram_writes: tokio_util::task::TaskTracker,
    telegram_persistence: garcon_stores::persistence::Persistence,
    observers: Observers,
    routes: RouteMap<Route>,
}

struct Observers {
    tracker: Rc<AttentionTracker>,
    settings_broadcast: SettingsBroadcast,
}

pub(crate) fn compose_workspace_features(
    options: WorkspaceFeaturesOptions<'_>,
) -> ExecutorResult<WorkspaceFeatures> {
    let WorkspaceFeaturesOptions {
        execution,
        approvals,
        registry,
        settings,
        metadata,
        sockets,
        telegram,
        project_base_path,
        search_settings,
        telegram_transport,
    } = options;
    let notifier = match telegram_transport {
        Some(transport) => TelegramNotifier::with_transport(telegram.bot_token(), transport),
        None => TelegramNotifier::new(telegram.bot_token()),
    };
    let notifier = Rc::new(notifier);
    let tracker = AttentionTracker::attach(
        WorkspaceAttentionHost {
            settings: settings.clone(),
            telegram_settings: telegram.clone(),
            chats: registry,
            metadata,
            agents: execution.runtime.directory.clone(),
        },
        notifier.clone(),
        &execution.runtime.registry,
        &execution.runtime.coordinator,
    );
    tracker.watch_script_approvals(approvals);
    let remote_settings = Rc::new(WorkspaceSettings {
        settings: settings.clone(),
        telegram: telegram.clone(),
        project_base_path,
        discovery: Rc::new(AgentGenerationSource {
            directory: execution.runtime.directory.clone(),
            catalog: execution.runtime.catalog.clone(),
        }),
        directory: execution.runtime.directory.clone(),
        endpoints: execution.runtime.endpoints.clone(),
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
    let observers = Observers {
        tracker,
        settings_broadcast,
    };
    let telegram_requests = TrackedTasks::default();
    let telegram_writes = tokio_util::task::TaskTracker::new();
    let telegram_persistence = telegram.persistence();
    let routes = compose_routes([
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
        telegram_requests,
        telegram_writes,
        telegram_persistence,
        observers,
        routes,
    })
}

impl WorkspaceFeatures {
    pub(crate) fn stop(&mut self) {
        self.observers.tracker.stop();
        self.observers.settings_broadcast.stop();
    }

    pub(crate) async fn drain_telegram_routes(&self) {
        self.telegram_requests.close();
        self.telegram_requests.cancel();
        self.telegram_requests.wait().await;
        self.telegram_writes.close();
        self.telegram_writes.wait().await;
    }

    pub(crate) fn telegram_persistence(&self) -> garcon_stores::persistence::Persistence {
        self.telegram_persistence.clone()
    }

    pub(crate) fn routes(&self) -> &RouteMap<Route> {
        &self.routes
    }
}

impl Drop for WorkspaceFeatures {
    fn drop(&mut self) {
        self.stop();
        self.observers.tracker.cancel_pending();
        self.observers.settings_broadcast.cancel_pending();
    }
}
