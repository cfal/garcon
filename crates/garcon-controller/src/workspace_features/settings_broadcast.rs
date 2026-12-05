use std::rc::Rc;

use garcon_base::{
    event_loop::microtask_hop,
    log::{Logger, create_logger},
    subscription::Subscription,
    tracked_tasks::TrackedTasks,
};
use garcon_contract::ws_events::SettingsChangedMessage;
use garcon_http::routes::app_settings::{AppSettingsSnapshot, RemoteSettingsSource};
use garcon_stores::{
    settings::{LocalSettingsStore, SettingsChange},
    telegram_settings_store::LocalTelegramSettingsStore,
};
use serde::Serialize;

use crate::telegram::TelegramNotifier;

type Publish = dyn Fn(Vec<u8>);

pub(super) struct SettingsBroadcast {
    subscriptions: Option<[Subscription; 2]>,
    callback: Rc<BroadcastCallback>,
}

struct BroadcastCallback {
    source: Rc<dyn RemoteSettingsSource>,
    publish: Rc<Publish>,
    tasks: TrackedTasks,
}

impl SettingsBroadcast {
    pub(super) fn attach(
        settings: &Rc<LocalSettingsStore>,
        telegram: &Rc<LocalTelegramSettingsStore>,
        notifier: &Rc<TelegramNotifier>,
        source: Rc<dyn RemoteSettingsSource>,
        publish: Rc<Publish>,
    ) -> Self {
        let callback = Rc::new(BroadcastCallback {
            source,
            publish,
            tasks: TrackedTasks::default(),
        });
        let off_settings = settings.on_change(Rc::new({
            let weak = Rc::downgrade(&callback);
            move |change| {
                if matches!(change, SettingsChange::RemoteSettings)
                    && let Some(broadcast) = weak.upgrade()
                {
                    broadcast.publish();
                }
                Ok(())
            }
        }));
        let off_telegram = telegram.subscribe_changes(Rc::new({
            let weak = Rc::downgrade(&callback);
            let telegram = Rc::downgrade(telegram);
            let notifier = Rc::downgrade(notifier);
            move || {
                if let (Some(telegram), Some(notifier)) = (telegram.upgrade(), notifier.upgrade()) {
                    notifier.set_bot_token(telegram.bot_token());
                }
                if let Some(broadcast) = weak.upgrade() {
                    broadcast.publish();
                }
                Ok(())
            }
        }));
        Self {
            subscriptions: Some([off_settings, off_telegram]),
            callback,
        }
    }

    pub(super) fn stop(&mut self) {
        self.subscriptions.take();
        self.callback.tasks.close();
    }

    #[cfg(test)]
    pub(super) async fn drain(&self) {
        self.callback.tasks.wait().await;
    }

    pub(super) fn cancel_pending(&self) {
        self.callback.tasks.cancel();
    }
}

impl BroadcastCallback {
    fn publish(self: &Rc<Self>) {
        let current = Rc::downgrade(self);
        let source = self.source.clone();
        self.tasks.spawn_started(async move {
            let snapshot = source.remote_settings_snapshot().await;
            // Bun defers publication even when the snapshot is ready.
            microtask_hop().await;
            let result = snapshot.and_then(|settings| {
                serde_json::to_vec(&SettingsChanged {
                    kind: SettingsChangedMessage::TYPE,
                    settings,
                })
                .map_err(Into::into)
            });
            let Some(current) = current
                .upgrade()
                .filter(|current| !current.tasks.is_closed())
            else {
                return;
            };
            match result {
                Ok(payload) => (current.publish)(payload),
                Err(error) => create_logger("server")
                    .warn(&format!("failed to broadcast settings-changed: {error}")),
            }
        });
    }
}

#[derive(Serialize)]
struct SettingsChanged {
    #[serde(rename = "type")]
    kind: &'static str,
    settings: AppSettingsSnapshot,
}

#[cfg(test)]
mod tests;
