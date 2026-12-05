use std::{
    cell::{Cell, RefCell},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_contract::{
    settings::{DEFAULT_REMOTE_FEATURE_SETTINGS, RemotePathSettings, default_execution_defaults},
    ws_events::{ServerWsMessage, parse_server_ws_message},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, SystemClock};
use garcon_stores::{
    settings::LocalSettingsStoreOptions, telegram_settings_store::TelegramBotIdentity,
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::LocalSet,
};

use super::*;

struct Source(Rc<LocalTelegramSettingsStore>);

#[async_trait(?Send)]
impl RemoteSettingsSource for Source {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        Ok(AppSettingsSnapshot {
            version: 5,
            features: DEFAULT_REMOTE_FEATURE_SETTINGS,
            ui: Default::default(),
            ui_effective: Default::default(),
            paths: RemotePathSettings {
                pinned_project_paths: vec![],
                recent_project_paths: vec![],
                browse_start_path: String::new(),
                by_executor: None,
            },
            pinned_chat_ids: vec![],
            recent_agent_settings: vec![],
            execution_defaults: garcon_contract::settings::RemoteExecutionDefaults {
                global: default_execution_defaults(),
                by_agent: Default::default(),
            },
            project_base_path: "/fixture".into(),
            telegram: self.0.public_status(),
        })
    }
}

async fn setup(
    dir: &std::path::Path,
) -> (
    Rc<LocalSettingsStore>,
    Rc<LocalTelegramSettingsStore>,
    Rc<TelegramNotifier>,
) {
    let dir = dir.to_str().unwrap();
    let settings = LocalSettingsStore::open(dir, LocalSettingsStoreOptions::default())
        .await
        .unwrap();
    let telegram = Rc::new(
        LocalTelegramSettingsStore::open(dir, Arc::new(SystemClock))
            .await
            .unwrap(),
    );
    let notifier = Rc::new(TelegramNotifier::new(telegram.bot_token()));
    (settings, telegram, notifier)
}

#[tokio::test]
async fn telegram_change_refreshes_the_token_and_broadcasts_public_settings() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (settings, telegram, notifier) = setup(dir.path()).await;
            let (tx, mut rx) = mpsc::unbounded_channel();
            let broadcast = SettingsBroadcast::attach(
                &settings,
                &telegram,
                &notifier,
                Rc::new(Source(telegram.clone())),
                Rc::new(move |payload| tx.send(payload).unwrap()),
            );
            telegram
                .set_bot_token(
                    "synthetic-token",
                    TelegramBotIdentity {
                        id: Number(42.0),
                        username: "@fixture_bot".into(),
                        first_name: "Fixture".into(),
                    },
                )
                .await
                .unwrap();
            assert!(notifier.is_configured());
            let payload = tokio::time::timeout(Duration::from_secs(1), rx.recv())
                .await
                .unwrap()
                .unwrap();
            let message: Value = garcon_js::json::from_slice(&payload).unwrap();
            assert!(matches!(
                parse_server_ws_message(&message).unwrap(),
                Some(ServerWsMessage::SettingsChanged(_))
            ));
            assert_eq!(message["type"], "settings-changed");
            assert_eq!(message["settings"]["version"], 5);
            assert_eq!(
                message["settings"]["telegram"],
                json!({
                    "botTokenAvailable": true,
                    "botUsername": "fixture_bot",
                    "botFirstName": "Fixture",
                    "recipientUsername": null,
                    "recipientDisplayName": null,
                    "recipientLinked": false,
                    "pendingLink": false,
                    "linkUrl": null,
                })
            );
            assert!(
                !String::from_utf8(payload)
                    .unwrap()
                    .contains("synthetic-token")
            );
            broadcast.callback.publish();
            assert!(matches!(
                rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        })
        .await;
}

#[tokio::test]
async fn listeners_do_not_keep_the_store_or_notifier_alive() {
    let dir = tempfile::tempdir().unwrap();
    let (settings, telegram, notifier) = setup(dir.path()).await;
    let source = Rc::new(Source(telegram.clone()));
    let broadcast =
        SettingsBroadcast::attach(&settings, &telegram, &notifier, source, Rc::new(|_| {}));
    let weak_telegram = Rc::downgrade(&telegram);
    let weak_notifier = Rc::downgrade(&notifier);
    drop(notifier);
    drop(broadcast);
    drop(telegram);
    assert!(weak_telegram.upgrade().is_none());
    assert!(weak_notifier.upgrade().is_none());
}

#[tokio::test]
async fn dropping_the_observer_unsubscribes_from_both_stores() {
    let dir = tempfile::tempdir().unwrap();
    let (settings, telegram, notifier) = setup(dir.path()).await;
    let broadcast = SettingsBroadcast::attach(
        &settings,
        &telegram,
        &notifier,
        Rc::new(Source(telegram.clone())),
        Rc::new(|_| panic!("detached observer must not broadcast")),
    );
    let callback = broadcast.callback.clone();
    drop(broadcast);
    // Keeping the callback alive distinguishes unsubscription from a failed weak upgrade.
    settings.set_ui_settings(&Default::default()).await.unwrap();
    telegram
        .set_bot_token(
            "synthetic-token",
            TelegramBotIdentity {
                id: Number(42.0),
                username: "fixture_bot".into(),
                first_name: "Fixture".into(),
            },
        )
        .await
        .unwrap();
    assert!(!notifier.is_configured());
    drop(callback);
}

struct ParkedSnapshot {
    source: Source,
    started: RefCell<Option<oneshot::Sender<()>>>,
    release: RefCell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl RemoteSettingsSource for ParkedSnapshot {
    async fn remote_settings_snapshot(&self) -> ExecutorResult<AppSettingsSnapshot> {
        let snapshot = self.source.remote_settings_snapshot().await?;
        self.started.take().unwrap().send(()).unwrap();
        let release = self.release.take().unwrap();
        release.await?;
        Ok(snapshot)
    }
}

#[tokio::test]
async fn publishes_held_startup_settings_before_the_reply_releases_the_turn() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (settings, telegram, notifier) = setup(dir.path()).await;
            let (started, mut entered) = oneshot::channel();
            let (release_snapshot, gate) = oneshot::channel();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let _broadcast = SettingsBroadcast::attach(
                &settings,
                &telegram,
                &notifier,
                Rc::new(ParkedSnapshot {
                    source: Source(telegram.clone()),
                    started: RefCell::new(Some(started)),
                    release: RefCell::new(Some(gate)),
                }),
                Rc::new(move |payload| tx.send(payload).unwrap()),
            );
            settings
                .record_chat_startup(&json!({
                    "agentId": "codex", "model": "fixture", "projectPath": "/fixture"
                }))
                .await;
            assert_eq!(entered.try_recv(), Ok(()));
            assert!(matches!(
                rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            release_snapshot.send(()).unwrap();

            let (release_turn, held_turn) = oneshot::channel();
            let reply = tokio::task::spawn_local(async move {
                microtask_hop().await;
                let payload = rx
                    .try_recv()
                    .expect("settings published before the start reply");
                let message: Value = garcon_js::json::from_slice(&payload).unwrap();
                assert_eq!(message["type"], "settings-changed");
                assert_eq!(message["settings"]["version"], 5);
                release_turn.send(()).unwrap();
            });
            reply.await.unwrap();
            held_turn.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_drains_a_settings_snapshot_without_publishing_it() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (settings, telegram, notifier) = setup(dir.path()).await;
            let (started, mut entered) = oneshot::channel();
            let (release, gate) = oneshot::channel();
            let published = Rc::new(Cell::new(false));
            let mut broadcast = SettingsBroadcast::attach(
                &settings,
                &telegram,
                &notifier,
                Rc::new(ParkedSnapshot {
                    source: Source(telegram.clone()),
                    started: RefCell::new(Some(started)),
                    release: RefCell::new(Some(gate)),
                }),
                Rc::new({
                    let published = published.clone();
                    move |_| published.set(true)
                }),
            );
            broadcast.callback.publish();
            assert_eq!(entered.try_recv(), Ok(()));
            broadcast.stop();
            assert!(
                tokio::time::timeout(Duration::ZERO, broadcast.drain())
                    .await
                    .is_err()
            );
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), broadcast.drain())
                .await
                .unwrap();
            assert!(!published.get());
        })
        .await;
}
