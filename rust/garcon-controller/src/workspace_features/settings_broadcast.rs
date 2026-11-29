use std::rc::Rc;

use garcon_base::{
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::ws_events::SettingsChangedMessage;
use garcon_http::routes::app_settings::{AppSettingsSnapshot, RemoteSettingsSource};
use garcon_stores::{
    settings::{SettingsChange, SettingsStore},
    telegram_settings_store::TelegramSettingsStore,
};
use serde::Serialize;

use crate::telegram::TelegramNotifier;

type Publish = dyn Fn(Vec<u8>);

pub(super) struct SettingsBroadcast {
    _subscriptions: [Subscription; 2],
    _callback: Rc<BroadcastCallback>,
}

struct BroadcastCallback {
    source: Rc<dyn RemoteSettingsSource>,
    publish: Rc<Publish>,
}

impl SettingsBroadcast {
    pub(super) fn attach(
        settings: &Rc<SettingsStore>,
        telegram: &Rc<TelegramSettingsStore>,
        notifier: &Rc<TelegramNotifier>,
        source: Rc<dyn RemoteSettingsSource>,
        publish: Rc<Publish>,
    ) -> Self {
        let callback = Rc::new(BroadcastCallback { source, publish });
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
        let off_telegram = telegram.on_changed(Rc::new({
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
            _subscriptions: [
                Subscription::new(off_settings),
                off_telegram.into_subscription(),
            ],
            _callback: callback,
        }
    }
}

impl BroadcastCallback {
    fn publish(self: &Rc<Self>) {
        let current = Rc::downgrade(self);
        let source = self.source.clone();
        tokio::task::spawn_local(async move {
            let result = async {
                let settings = source.remote_settings_snapshot().await?;
                Ok::<_, Box<dyn std::error::Error>>(serde_json::to_vec(&SettingsChanged {
                    kind: SettingsChangedMessage::TYPE,
                    settings,
                })?)
            }
            .await;
            let Some(current) = current.upgrade() else {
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
