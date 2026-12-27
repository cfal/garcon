use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crate::credentials::{
    CommittedOwner, CredentialCandidate, CredentialNamespace, CredentialReference, CredentialSlot,
    CredentialStore, OwnerFile,
};
use crate::error::{StoreError, StoreResult};
use crate::persistence::{AdmittedWrites, Persistence, WriteAdmission};
use crate::revisioned_catalog::MAX_REVISION;
use async_trait::async_trait;
use garcon_base::errors::NamedError;
use garcon_base::json_file_store::{
    JsonFileStore, ReplacementRefusal, StoredContents, StoredJsonWriter,
};
use garcon_base::keyed_lock::KeyedLock;
use garcon_base::listener_set::ListenerSet;
use garcon_base::log::{Logger, create_logger};
use garcon_base::sensitive::SensitiveString;
use garcon_base::subscription::Subscription;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::settings::RemoteTelegramStatus;
use garcon_interface::domain_error::DomainError;
use garcon_js::clock::{parse_iso_timestamp, to_iso_string};
use garcon_js::{Clock, Number, is_safe_integer, trim};
use serde::Serialize;
use serde_json::Value;

type BoxError = Box<dyn Error>;
type ChangeListener = dyn Fn() -> Result<(), BoxError>;
const LINK_TTL: Duration = Duration::from_secs(10 * 60);
const WRITE_LOCK: &str = "telegram-settings";
const SNAPSHOT_VERSION: u8 = 2;

#[derive(Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TelegramSettings {
    #[serde(rename = "botTokenCredential", skip_serializing_if = "Option::is_none")]
    bot_token: Option<CredentialReference>,
    bot_id: Option<Number>,
    bot_username: String,
    bot_first_name: String,
    recipient_username: String,
    recipient_display_name: String,
    chat_id: String,
    pending_link_code: String,
    pending_link_created_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pending_link_id: String,
    update_offset: Option<Number>,
    #[serde(skip_serializing_if = "is_initial_revision")]
    revision: u64,
}

fn is_initial_revision(revision: &u64) -> bool {
    *revision == 0
}

#[derive(Serialize)]
pub struct NotificationSettingsSnapshot {
    version: u8,
    telegram: TelegramSettings,
}

enum LoadedNotifications {
    Current(TelegramSettings),
    Legacy {
        settings: TelegramSettings,
        bot_token: SensitiveString,
    },
}

pub struct TelegramRecipientLink {
    pub url: String,
    pub id: String,
    pub revision: u64,
}

pub struct TelegramBotIdentity {
    pub id: Number,
    pub username: String,
    pub first_name: String,
}

pub struct TelegramResolvedRecipient {
    pub chat_id: String,
    pub username: Option<String>,
    pub display_name: Option<String>,
}

pub struct TelegramLinkResolution {
    pub recipient: Option<TelegramResolvedRecipient>,
    pub next_offset: Option<Number>,
}

#[derive(Clone)]
pub struct TelegramPendingRecipientLink {
    pub bot_token: CredentialReference,
    pub bot_id: Option<Number>,
    pub link_id: String,
    pub link_code: String,
    pub offset: Option<Number>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelegramDeliveryTarget {
    pub bot_token: CredentialReference,
    pub chat_id: String,
}

#[async_trait(?Send)]
pub trait TelegramTokenSource {
    fn is_configured(&self) -> bool;
    fn delivery_target(&self) -> Option<TelegramDeliveryTarget>;
    async fn read_bot_token(
        &self,
        expected: Option<&CredentialReference>,
    ) -> StoreResult<Option<SensitiveString>>;
}

pub struct TelegramSettingsStore {
    file_path: PathBuf,
    clock: Rc<dyn Clock>,
    link_code: fn() -> io::Result<String>,
    snapshot: RefCell<TelegramSettings>,
    unavailable: Cell<bool>,
    unreadable_token: RefCell<Option<CredentialReference>>,
    changes: Rc<AdmittedWrites>,
    write_lock: KeyedLock,
    persistence: Persistence,
    writer: Rc<dyn StoredJsonWriter<NotificationSettingsSnapshot>>,
    credentials: Rc<CredentialStore>,
    listeners: ListenerSet<ChangeListener>,
    logger: Rc<dyn Logger>,
}

impl TelegramSettingsStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(config_dir: impl AsRef<Path>, clock: Rc<dyn Clock>) -> StoreResult<Self> {
        Self::open_with(
            config_dir,
            clock,
            random_link_code,
            Rc::new(JsonFileStore::default()),
        )
        .await
    }

    async fn open_with(
        config_dir: impl AsRef<Path>,
        clock: Rc<dyn Clock>,
        link_code: fn() -> io::Result<String>,
        writer: Rc<dyn StoredJsonWriter<NotificationSettingsSnapshot>>,
    ) -> StoreResult<Self> {
        let config_dir = config_dir.as_ref();
        tokio::fs::create_dir_all(config_dir).await?;
        let credentials = CredentialStore::open(config_dir, CredentialNamespace::Telegram).await?;
        let file_path = config_dir.join(garcon_base::private_file::NOTIFICATION_SETTINGS_FILE);
        let loaded = credentials
            .load_owner(
                &file_path,
                &snapshot(TelegramSettings::default()),
                async || read(&file_path).await,
            )
            .await?;
        let settings = match loaded {
            OwnerFile::Initialized => TelegramSettings::default(),
            OwnerFile::Loaded(loaded, contents) => {
                publish_loaded(&file_path, &credentials, &*writer, loaded, contents).await?
            }
        };
        let store = Self {
            file_path,
            clock,
            link_code,
            snapshot: RefCell::new(settings),
            unavailable: Cell::new(false),
            unreadable_token: RefCell::default(),
            changes: Rc::default(),
            write_lock: KeyedLock::new(),
            persistence: Persistence::default(),
            writer,
            credentials,
            listeners: ListenerSet::default(),
            logger: Rc::new(create_logger("notifications:telegram")),
        };
        if let Err(error) = store.read_bot_token(None).await {
            store.logger.warn(&error.to_string());
        }
        Ok(store)
    }

    pub fn is_configured(&self) -> bool {
        self.snapshot.borrow().bot_token.is_some()
    }

    pub fn bot_token_reference(&self) -> Option<CredentialReference> {
        self.snapshot.borrow().bot_token.clone()
    }

    pub fn recipient_chat_id(&self) -> String {
        self.snapshot.borrow().chat_id.clone()
    }

    pub fn delivery_target(&self) -> Option<TelegramDeliveryTarget> {
        let telegram = self.snapshot.borrow();
        let bot_token = telegram.bot_token.clone()?;
        (!telegram.chat_id.is_empty()).then(|| TelegramDeliveryTarget {
            bot_token,
            chat_id: telegram.chat_id.clone(),
        })
    }

    pub fn delivery_target_at(&self, expected: u64) -> StoreResult<Option<TelegramDeliveryTarget>> {
        self.assert_revision(expected)?;
        Ok(self.delivery_target())
    }

    pub fn pending_recipient_link(&self) -> Option<TelegramPendingRecipientLink> {
        let telegram = self.snapshot.borrow();
        let bot_token = telegram.bot_token.clone()?;
        self.has_active_pending_link(&telegram)
            .then(|| TelegramPendingRecipientLink {
                bot_token,
                bot_id: telegram.bot_id,
                link_id: telegram.pending_link_id.clone(),
                link_code: telegram.pending_link_code.clone(),
                offset: telegram.update_offset,
            })
    }

    pub fn public_status(&self) -> RemoteTelegramStatus {
        let telegram = self.snapshot.borrow();
        let present = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        RemoteTelegramStatus {
            bot_token_available: telegram.bot_token.is_some(),
            bot_username: present(&telegram.bot_username),
            bot_first_name: present(&telegram.bot_first_name),
            recipient_username: present(&telegram.recipient_username),
            recipient_display_name: present(&telegram.recipient_display_name),
            recipient_linked: !telegram.chat_id.is_empty(),
            pending_link: self.has_active_pending_link(&telegram),
            pending_link_id: self
                .has_active_pending_link(&telegram)
                .then(|| present(&telegram.pending_link_id))
                .flatten(),
            revision: telegram.revision,
            storage_unavailable: self.unavailable.get(),
            bot_token_unreadable: telegram.bot_token.is_some()
                && *self.unreadable_token.borrow() == telegram.bot_token,
        }
    }

    pub fn subscribe_changes(&self, listener: Rc<ChangeListener>) -> Subscription {
        self.listeners.subscribe(listener)
    }

    pub fn revision(&self) -> u64 {
        self.snapshot.borrow().revision
    }

    pub fn admit_change(&self) -> WriteAdmission {
        self.changes.admit()
    }

    pub async fn changes_settled(&self) {
        self.changes.settled().await;
    }

    pub fn assert_revision(&self, expected: u64) -> StoreResult<()> {
        if self.revision() != expected {
            return Err(settings_changed());
        }
        Ok(())
    }

    fn assert_revision_available(&self) -> StoreResult<()> {
        if self.revision() >= MAX_REVISION {
            return Err("Telegram settings revision exhausted".into());
        }
        Ok(())
    }

    pub async fn set_bot_token(
        &self,
        token: &SensitiveString,
        identity: TelegramBotIdentity,
        expected_revision: u64,
    ) -> StoreResult<u64> {
        let token = SensitiveString::new(trim(token.expose()).to_owned());
        if token.is_empty() {
            return Err("botToken is required".into());
        }
        let prepare = async || self.assert_revision(expected_revision);
        self.mutate_with_token(Some(token), prepare, move |telegram, reference| {
            *telegram = TelegramSettings {
                bot_token: reference,
                bot_id: Some(identity.id),
                bot_username: normalize_username(&identity.username),
                bot_first_name: identity.first_name,
                ..Default::default()
            };
            Ok(((), true))
        })
        .await
        .map(|((), revision)| revision)
    }

    pub async fn clear_bot_token(
        &self,
        expected_revision: u64,
        before_clear: impl Future<Output = StoreResult<()>>,
    ) -> StoreResult<u64> {
        let prepare = async || {
            self.assert_revision(expected_revision)?;
            self.assert_revision_available()?;
            before_clear.await
        };
        self.mutate_with_token(None, prepare, |telegram, _| {
            *telegram = TelegramSettings::default();
            Ok(((), true))
        })
        .await
        .map(|((), revision)| revision)
    }

    pub async fn while_deliverable(
        &self,
        expected_revision: u64,
        operation: impl Future<Output = StoreResult<()>>,
    ) -> StoreResult<()> {
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                self.committed_settings().await?;
                self.assert_revision(expected_revision)?;
                if self.delivery_target().is_none() {
                    return Err(DomainError::new_validation(
                        "Connect a Telegram bot and recipient before enabling notifications",
                    )
                    .into());
                }
                self.read_bot_token(None).await?;
                operation.await
            })
            .await?
    }

    pub async fn begin_recipient_link(
        &self,
        expected_revision: u64,
    ) -> StoreResult<TelegramRecipientLink> {
        let ((url, id), revision) = self
            .mutate(|telegram| {
                self.assert_revision(expected_revision)?;
                if telegram.bot_token.is_none() || telegram.bot_username.is_empty() {
                    return Err("Telegram bot token is not configured".into());
                }
                telegram.pending_link_code = (self.link_code)()?;
                telegram.pending_link_created_at = to_iso_string(self.clock.now_ms())?;
                telegram.pending_link_id = uuid::Uuid::new_v4().to_string();
                let link = (
                    link_url(telegram).unwrap_or_default(),
                    telegram.pending_link_id.clone(),
                );
                Ok((link, true))
            })
            .await?;
        Ok(TelegramRecipientLink { url, id, revision })
    }

    pub async fn apply_recipient_link_result(
        &self,
        expected: &TelegramPendingRecipientLink,
        result: TelegramLinkResolution,
    ) -> StoreResult<Option<u64>> {
        self.mutate(|telegram| {
            if !self.has_active_pending_link(telegram)
                || telegram.pending_link_id != expected.link_id
                || telegram.pending_link_code != expected.link_code
                || telegram.bot_token.as_ref() != Some(&expected.bot_token)
                || telegram.bot_id != expected.bot_id
            {
                return Ok((false, false));
            }
            let next_offset = match result.next_offset {
                Some(Number(offset)) => {
                    let previous = telegram.update_offset.unwrap_or(Number(0.0)).0;
                    Some(Number(if offset.is_nan() {
                        offset
                    } else {
                        previous.max(offset)
                    }))
                }
                None => telegram.update_offset,
            };
            if result.recipient.is_none() && next_offset == telegram.update_offset {
                return Ok((true, false));
            }
            telegram.update_offset = next_offset;
            if let Some(recipient) = result.recipient {
                telegram.chat_id = recipient.chat_id;
                telegram.recipient_username =
                    normalize_username(recipient.username.as_deref().unwrap_or_default());
                telegram.recipient_display_name = recipient.display_name.unwrap_or_default();
                telegram.pending_link_code.clear();
                telegram.pending_link_created_at.clear();
                telegram.pending_link_id.clear();
            }
            Ok((true, true))
        })
        .await
        .map(|(applied, revision)| applied.then_some(revision))
    }

    pub async fn clear_recipient(&self, expected_revision: u64) -> StoreResult<u64> {
        self.mutate(|telegram| {
            self.assert_revision(expected_revision)?;
            telegram.recipient_username.clear();
            telegram.recipient_display_name.clear();
            telegram.chat_id.clear();
            telegram.pending_link_code.clear();
            telegram.pending_link_created_at.clear();
            telegram.pending_link_id.clear();
            Ok(((), true))
        })
        .await
        .map(|((), revision)| revision)
    }

    fn has_active_pending_link(&self, telegram: &TelegramSettings) -> bool {
        !telegram.pending_link_code.is_empty()
            && !telegram.pending_link_id.is_empty()
            && parse_iso_timestamp(&telegram.pending_link_created_at).is_some_and(|created_at| {
                self.clock.now_ms().saturating_sub(created_at) <= LINK_TTL.as_millis() as i64
            })
    }

    fn assert_available(&self) -> StoreResult<()> {
        if self.unavailable.get() {
            return Err(storage_unavailable());
        }
        Ok(())
    }

    async fn committed_settings(&self) -> StoreResult<TelegramSettings> {
        self.assert_available()?;
        crate::credentials::assert_regular_owner_file(&self.file_path).await?;
        assert_credentials_in_place(&self.credentials).await?;
        self.committed_owner()?
            .assert_current()
            .await
            .map_err(|_| settings_replaced())?;
        persisted_form(&self.snapshot.borrow())
    }

    async fn mutate<T>(
        &self,
        update: impl FnOnce(&mut TelegramSettings) -> StoreResult<(T, bool)>,
    ) -> StoreResult<(T, u64)> {
        self.mutate_with_token(None, async || Ok(()), |telegram, _| update(telegram))
            .await
    }

    async fn mutate_with_token<T>(
        &self,
        token: Option<SensitiveString>,
        prepare: impl AsyncFnOnce() -> StoreResult<()>,
        update: impl FnOnce(
            &mut TelegramSettings,
            Option<CredentialReference>,
        ) -> StoreResult<(T, bool)>,
    ) -> StoreResult<(T, u64)> {
        let (outcome, published) = self
            .persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                let mut telegram = self.committed_settings().await?;
                prepare().await?;
                let previous = telegram.bot_token.clone();
                let candidate = match &token {
                    Some(token) => Some(
                        self.credentials
                            .create(&CredentialSlot::TelegramBotToken, token)
                            .await
                            .map_err(|_| token_not_saved())?,
                    ),
                    None => None,
                };
                let reference = candidate
                    .as_ref()
                    .map(|candidate| candidate.reference().clone());
                let (result, changed) = match update(&mut telegram, reference) {
                    Ok(updated) => updated,
                    Err(error) => {
                        self.abandon(candidate).await;
                        return Err(error);
                    }
                };
                if changed {
                    if let Err(error) = self.assert_revision_available() {
                        self.abandon(candidate).await;
                        return Err(error);
                    }
                    telegram.revision = self.revision() + 1;
                    let owner = self.committed_owner()?;
                    if let Err(error) = self
                        .writer
                        .replace_json(
                            &self.file_path,
                            &snapshot(telegram.clone()),
                            &self.credentials.check_replacement(&owner, &candidate),
                        )
                        .await
                    {
                        if error.renamed {
                            self.unavailable.set(true);
                            self.logger.warn(&format!(
                                "Telegram settings durability is unknown: {}",
                                error.cause
                            ));
                            return Ok((Err(storage_unavailable()), true));
                        }
                        discard_staged(&self.credentials, &owner, candidate).await;
                        return Err(match error.refusal() {
                            Some(ReplacementRefusal::Superseded(_)) => settings_replaced(),
                            Some(ReplacementRefusal::CredentialsDisplaced) => {
                                credentials_displaced()
                            }
                            Some(ReplacementRefusal::CredentialsAltered) => token_not_saved(),
                            _ => error.cause.into(),
                        });
                    }
                    let superseded =
                        previous.filter(|previous| telegram.bot_token.as_ref() != Some(previous));
                    self.snapshot.replace(telegram);
                    drop(candidate);
                    if let Some(superseded) = superseded
                        && let Err(error) = self
                            .credentials
                            .discard_if_current(&self.committed_owner()?, [superseded])
                            .await
                    {
                        self.logger.warn(&format!(
                            "Superseded Telegram credentials remain until the next startup: {}",
                            error.kind()
                        ));
                    }
                } else {
                    self.abandon(candidate).await;
                }
                Ok::<_, StoreError>((Ok((result, self.revision())), changed))
            })
            .await??;
        if published {
            self.notify_listeners();
        }
        outcome
    }

    fn committed_owner(&self) -> StoreResult<CommittedOwner<'_>> {
        Ok(CommittedOwner::new(
            &self.file_path,
            &snapshot(self.snapshot.borrow().clone()),
        )?)
    }

    fn notify_listeners(&self) {
        for listener in self.listeners.snapshot() {
            if let Err(error) = listener() {
                self.logger
                    .warn(&format!("A Telegram settings listener failed: {error}"));
            }
        }
    }

    fn record_token_read(&self, reference: &CredentialReference, readable: bool) {
        if self.bot_token_reference().as_ref() != Some(reference) {
            return;
        }
        let unreadable = (!readable).then(|| reference.clone());
        if self.unreadable_token.replace(unreadable.clone()) != unreadable {
            self.notify_listeners();
        }
    }

    async fn abandon(&self, candidate: Option<CredentialCandidate>) {
        if let Ok(owner) = self.committed_owner() {
            discard_staged(&self.credentials, &owner, candidate).await;
        }
    }
}

#[async_trait(?Send)]
impl TelegramTokenSource for TelegramSettingsStore {
    fn is_configured(&self) -> bool {
        TelegramSettingsStore::is_configured(self)
    }

    fn delivery_target(&self) -> Option<TelegramDeliveryTarget> {
        TelegramSettingsStore::delivery_target(self)
    }

    async fn read_bot_token(
        &self,
        expected: Option<&CredentialReference>,
    ) -> StoreResult<Option<SensitiveString>> {
        self.assert_available()?;
        let Some(reference) = self.bot_token_reference() else {
            return Ok(None);
        };
        if expected.is_some_and(|expected| expected != &reference) {
            return Err(settings_changed());
        }
        let token = self
            .credentials
            .read(&CredentialSlot::TelegramBotToken, &reference)
            .await;
        self.record_token_read(&reference, token.is_ok());
        let token = token.map_err(|_| {
            DomainError::new(
                ErrorCode::NOTIFICATION_CREDENTIAL_UNREADABLE,
                "The saved Telegram bot token could not be read. Save it again.",
                409,
                false,
            )
        })?;
        self.assert_available()?;
        if self.bot_token_reference().as_ref() != Some(&reference) {
            return Err(settings_changed());
        }
        Ok(Some(token))
    }
}

async fn assert_credentials_in_place(credentials: &CredentialStore) -> StoreResult<()> {
    credentials
        .assert_in_place()
        .await
        .map_err(|_| credentials_displaced())
}

fn token_not_saved() -> StoreError {
    "The Telegram bot token could not be saved.".into()
}

fn credentials_displaced() -> StoreError {
    "The Telegram credential directory was moved, replaced or opened to other accounts. Restart after checking configuration."
        .into()
}

fn settings_replaced() -> StoreError {
    "Notification settings changed outside Garcon. Restart to reload them.".into()
}

async fn discard_staged(
    credentials: &CredentialStore,
    owner: &CommittedOwner<'_>,
    candidate: Option<CredentialCandidate>,
) {
    if let Some(candidate) = candidate {
        let reference = candidate.reference().clone();
        drop(candidate);
        let _ = credentials.discard_if_current(owner, [reference]).await;
    }
}

fn settings_changed() -> StoreError {
    DomainError::new(
        ErrorCode::NOTIFICATION_SETTINGS_CHANGED,
        "Telegram settings changed. Try again.",
        409,
        false,
    )
    .into()
}

fn snapshot(telegram: TelegramSettings) -> NotificationSettingsSnapshot {
    NotificationSettingsSnapshot {
        version: SNAPSHOT_VERSION,
        telegram,
    }
}

fn random_link_code() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    const HEX: &[u8] = b"0123456789abcdef";
    Ok(bytes
        .into_iter()
        .flat_map(|byte| {
            [
                HEX[(byte >> 4) as usize] as char,
                HEX[(byte & 0xf) as usize] as char,
            ]
        })
        .collect())
}

fn link_url(telegram: &TelegramSettings) -> Option<String> {
    (!telegram.bot_username.is_empty() && !telegram.pending_link_code.is_empty()).then(|| {
        format!(
            "https://t.me/{}?start={}",
            telegram.bot_username, telegram.pending_link_code
        )
    })
}

fn normalize_username(value: &str) -> String {
    trim(value).trim_start_matches('@').to_lowercase()
}

fn normalize_snapshot(value: &Value) -> StoreResult<LoadedNotifications> {
    let invalid = |message: &str| -> StoreError {
        NamedError {
            name: "TypeError".into(),
            message: message.into(),
            code: None,
        }
        .into()
    };
    if !value.is_object() {
        return Err(invalid("Notification state must be a JSON object"));
    }
    let telegram = &value["telegram"];
    let version = value["version"].as_f64();
    if !matches!(version, Some(1.0 | 2.0)) || !telegram.is_object() {
        return Err(invalid(
            "Notification state must use version 2 with a telegram object",
        ));
    }
    let string = |key| telegram[key].as_str().unwrap_or_default();
    let safe_integer = |key| telegram[key].as_f64().filter(|v| is_safe_integer(*v));
    let mut settings = TelegramSettings {
        bot_token: None,
        bot_id: safe_integer("botId").map(Number),
        bot_username: normalize_username(string("botUsername")),
        bot_first_name: string("botFirstName").into(),
        recipient_username: normalize_username(string("recipientUsername")),
        recipient_display_name: string("recipientDisplayName").into(),
        chat_id: string("chatId").into(),
        pending_link_code: string("pendingLinkCode").into(),
        pending_link_created_at: string("pendingLinkCreatedAt").into(),
        pending_link_id: string("pendingLinkId").into(),
        revision: match telegram.get("revision") {
            None => 0,
            Some(value) => value
                .as_f64()
                .filter(|value| is_safe_integer(*value) && *value >= 0.0)
                .map(|value| value as u64)
                .ok_or_else(|| invalid("Invalid notification settings revision"))?,
        },
        update_offset: safe_integer("updateOffset")
            .filter(|v| *v >= 0.0)
            .map(Number),
    };
    if version == Some(1.0) {
        if telegram.get("botTokenCredential").is_some() {
            return Err(invalid(
                "Credential references require notification state version 2",
            ));
        }
        let bot_token = match telegram.get("botToken") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(token)) => token.to_owned(),
            Some(_) => return Err(invalid("Invalid Telegram bot token")),
        };
        return Ok(LoadedNotifications::Legacy {
            settings,
            bot_token: SensitiveString::new(bot_token),
        });
    }
    if telegram.get("botToken").is_some() {
        return Err(invalid(
            "Credential values must not appear in notification settings",
        ));
    }
    settings.bot_token = match telegram.get("botTokenCredential") {
        None => None,
        Some(reference) => Some(
            CredentialReference::parse(reference)
                .ok_or_else(|| invalid("Invalid Telegram credential reference"))?,
        ),
    };
    Ok(LoadedNotifications::Current(settings))
}

fn persisted_form(telegram: &TelegramSettings) -> StoreResult<TelegramSettings> {
    match normalize_snapshot(&serde_json::to_value(snapshot(telegram.clone()))?)? {
        LoadedNotifications::Current(settings) => Ok(settings),
        LoadedNotifications::Legacy { .. } => Err("Unexpected notification state version".into()),
    }
}

async fn read(path: &Path) -> StoreResult<Option<(LoadedNotifications, StoredContents)>> {
    Ok(JsonFileStore::default()
        .read_regular_json_state_file(
            path,
            || None,
            |value, contents| Ok(Some((normalize_snapshot(&value)?, contents))),
        )
        .await?)
}

async fn publish_loaded(
    file_path: &Path,
    credentials: &CredentialStore,
    writer: &dyn StoredJsonWriter<NotificationSettingsSnapshot>,
    loaded: LoadedNotifications,
    contents: StoredContents,
) -> StoreResult<TelegramSettings> {
    let owner = CommittedOwner::loaded(file_path, contents);
    let (settings, candidate, migrated) = match loaded {
        LoadedNotifications::Current(settings) => (settings, None, false),
        LoadedNotifications::Legacy {
            mut settings,
            bot_token,
        } => {
            garcon_base::private_file::assert_single_link(file_path).await?;
            let candidate = if bot_token.is_empty() {
                None
            } else {
                Some(
                    credentials
                        .create(&CredentialSlot::TelegramBotToken, &bot_token)
                        .await?,
                )
            };
            settings.bot_token = candidate
                .as_ref()
                .map(|candidate| candidate.reference().clone());
            if !settings.pending_link_code.is_empty() {
                settings.pending_link_id = uuid::Uuid::new_v4().to_string();
            }
            (settings, candidate, true)
        }
    };
    let mut check = credentials.check_replacement(&owner, &candidate);
    if migrated {
        check = check.removing_plaintext();
    }
    let published = snapshot(settings.clone());
    if let Err(error) = writer.replace_json(file_path, &published, &check).await {
        if !error.renamed {
            discard_staged(credentials, &owner, candidate).await;
        }
        return Err(error.cause.into());
    }
    drop(candidate);
    let reachable: HashSet<_> = settings
        .bot_token
        .iter()
        .map(CredentialReference::generation)
        .collect();
    let owner = CommittedOwner::new(file_path, &published)?;
    if let Err(error) = credentials.sweep(&owner, &reachable).await {
        create_logger("notifications:telegram").warn(&format!(
            "Unreachable Telegram credentials remain until the next startup: {}",
            error.kind()
        ));
    }
    Ok(settings)
}

#[cfg(feature = "test-support")]
pub mod testing {
    use std::{cell::RefCell, path::Path, rc::Rc};

    use garcon_js::Clock;
    use tokio::sync::oneshot;

    use garcon_base::json_file_store::{AtomicWriteFailure, ReplacementCheck};

    use super::{
        JsonFileStore, NotificationSettingsSnapshot, StoredJsonWriter, TelegramSettingsStore,
        random_link_code,
    };
    use crate::error::StoreResult;

    pub async fn open_gated(
        config_dir: impl AsRef<Path>,
        clock: Rc<dyn Clock>,
        gate: Rc<WriteGate>,
    ) -> StoreResult<TelegramSettingsStore> {
        TelegramSettingsStore::open_with(config_dir, clock, random_link_code, gate).await
    }

    pub struct WriteGate {
        inner: Rc<dyn StoredJsonWriter<NotificationSettingsSnapshot>>,
        hold: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    }

    impl Default for WriteGate {
        fn default() -> Self {
            Self {
                inner: Rc::new(JsonFileStore::default()),
                hold: RefCell::new(None),
            }
        }
    }

    impl WriteGate {
        pub fn hold_next_write(&self) -> WriteHold {
            let (arrived, reached) = oneshot::channel();
            let (release, released) = oneshot::channel();
            self.hold.replace(Some((arrived, released)));
            WriteHold {
                reached,
                release: Some(release),
            }
        }
    }

    pub struct WriteHold {
        pub reached: oneshot::Receiver<()>,
        release: Option<oneshot::Sender<()>>,
    }

    impl WriteHold {
        pub fn release(mut self) {
            if let Some(release) = self.release.take() {
                let _ = release.send(());
            }
        }
    }

    #[async_trait::async_trait(?Send)]
    impl StoredJsonWriter<NotificationSettingsSnapshot> for WriteGate {
        async fn replace_json(
            &self,
            path: &Path,
            candidate: &NotificationSettingsSnapshot,
            check: &ReplacementCheck<'_>,
        ) -> Result<(), AtomicWriteFailure> {
            let held = self.hold.borrow_mut().take();
            if let Some((arrived, released)) = held {
                let _ = arrived.send(());
                let _ = released.await;
            }
            self.inner.replace_json(path, candidate, check).await
        }
    }
}

#[cfg(test)]
mod tests;

fn storage_unavailable() -> StoreError {
    DomainError::new(
        ErrorCode::NOTIFICATION_STORAGE_UNAVAILABLE,
        "Telegram settings durability is unknown. Restart after checking configuration.",
        503,
        false,
    )
    .into()
}
