use std::path::{Path, PathBuf};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet},
    error::Error,
    ffi::OsString,
    io,
    rc::Rc,
    time::Duration,
};

use crate::persistence::Persistence;
use garcon_base::{
    errors::{DiagnosticError, ErrorInput, ErrorMetadata, js_string},
    json_file_store::{
        AtomicJsonWriter, JsonFileStore, containing_dir, file_name_text, sync_directory,
    },
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
    private_file,
    reference_retention::{ReferenceLease, RetainReferences},
    stored_json::{MalformedStoredJsonError, parse_stored_json},
};
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::{
    executors::effective_executor_id,
    garcon_schedule::scheduled_prompt_label,
    public_refusal::PublicRefusal,
    scheduled_prompts::{
        SCHEDULED_PROMPT_CHAT_ID_MAX_BYTES, SCHEDULED_PROMPT_MAX_COUNT, ScheduledPrompt,
        ScheduledPromptCounts, ScheduledPromptSchedule, ScheduledPromptScheduleInput,
        ScheduledPromptTarget, ScheduledPromptsSummary, normalize_scheduled_prompt,
    },
};
use garcon_js::{
    clock::{Clock, InvalidTimeValue, SystemClock, parse_iso_timestamp, to_iso_string},
    json::{as_number, parse_replacing_lone_surrogates_with},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{fs, io::AsyncWriteExt};
use uuid::Uuid;

use crate::revisioned_catalog::reordered_by_id;

mod workflow_grant;
pub use workflow_grant::WorkflowScheduleGrant;
mod workflow_prompt;
pub use workflow_prompt::WorkflowPromptGrant;

type Result<T> = StoreResult<T>;

const FILE_NAME: &str = "scheduled-prompts.json";
const FILE_VERSION: u64 = 4;
const WRITE_LOCK: &str = "scheduled-prompts";
const MAX_WORKFLOW_SCHEDULES: usize = 64;
const MINUTE: Duration = Duration::from_secs(60);
const LONE_SURROGATE_PROBE: &[u8; 6] = b"\\uFFFF";
const INVALID_STORED_WORKFLOW_CONSENT: &str = "Invalid stored workflow schedule consent.";

mod writer {
    use serde::{
        Serialize, Serializer,
        ser::{SerializeMap, SerializeSeq},
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::{
        ScheduledPrompt, ScheduledPromptWriteError, WorkflowPromptGrant, WorkflowScheduleGrant,
    };

    #[derive(Clone)]
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Re-exported only for test-support writers.")
    )]
    pub struct ScheduledPromptsFile {
        pub(super) version: u64,
        pub(super) revision: u64,
        pub(super) prompts: Vec<ScheduledPrompt>,
        pub(super) workflow_grants: BTreeMap<String, WorkflowScheduleGrant>,
        pub(super) workflow_prompts: BTreeMap<String, WorkflowPromptGrant>,
    }

    impl Serialize for ScheduledPromptsFile {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut file = serializer.serialize_map(None)?;
            file.serialize_entry("version", &self.version)?;
            file.serialize_entry("revision", &self.revision)?;
            file.serialize_entry("prompts", &StoredPrompts(self))?;
            if !self.workflow_grants.is_empty() {
                file.serialize_entry("workflowGrants", &self.workflow_grants)?;
            }
            if !self.workflow_prompts.is_empty() {
                file.serialize_entry("workflowPrompts", &self.workflow_prompts)?;
            }
            file.end()
        }
    }

    struct StoredPrompts<'a>(&'a ScheduledPromptsFile);

    impl Serialize for StoredPrompts<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct WorkflowPrompt<'a> {
                #[serde(flatten)]
                prompt: &'a ScheduledPrompt,
                workflow_created: bool,
            }

            let mut prompts = serializer.serialize_seq(Some(self.0.prompts.len()))?;
            for prompt in &self.0.prompts {
                if self.0.workflow_prompts.contains_key(&prompt.id) {
                    prompts.serialize_element(&WorkflowPrompt {
                        prompt,
                        workflow_created: true,
                    })?;
                } else {
                    prompts.serialize_element(prompt)?;
                }
            }
            prompts.end()
        }
    }

    impl Default for ScheduledPromptsFile {
        fn default() -> Self {
            Self {
                version: super::FILE_VERSION,
                revision: 0,
                prompts: Vec::new(),
                workflow_grants: BTreeMap::new(),
                workflow_prompts: BTreeMap::new(),
            }
        }
    }

    #[async_trait::async_trait(?Send)]
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Re-exported only for test-support writers.")
    )]
    pub trait ScheduledPromptWriter {
        async fn write(
            &self,
            path: &Path,
            file: &ScheduledPromptsFile,
        ) -> std::result::Result<(), ScheduledPromptWriteError>;
    }
}

#[cfg(feature = "test-support")]
pub use writer::{ScheduledPromptWriter, ScheduledPromptsFile};

struct NormalizedScheduledPromptsFile {
    file: writer::ScheduledPromptsFile,
    source_version: u64,
    ignored_prompt_count: usize,
    dropped_grants: bool,
    invalid_container_shape: bool,
    disabled_prompt_ids: Vec<String>,
}

impl Default for NormalizedScheduledPromptsFile {
    fn default() -> Self {
        Self {
            file: writer::ScheduledPromptsFile::default(),
            source_version: FILE_VERSION,
            ignored_prompt_count: 0,
            dropped_grants: false,
            invalid_container_shape: false,
            disabled_prompt_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceClaim {
    pub scheduled_prompt: ScheduledPrompt,
    pub next_scheduled_prompt: Option<ScheduledPrompt>,
    #[serde(skip)]
    pub workflow_grant: Option<WorkflowScheduleGrant>,
    #[serde(skip)]
    pub workflow_prompt: Option<WorkflowPromptGrant>,
}

pub enum WorkflowOccurrenceSettlement {
    Committed,
    Refused,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconciliationEvent {
    pub scheduled_prompt_id: String,
    pub prompt_label: String,
    pub message: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconciliationResult {
    pub changed: bool,
    pub events: Vec<ReconciliationEvent>,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ScheduledPromptDomainError {
    pub code: String,
    pub message: String,
    pub status: u16,
    pub retryable: bool,
}

impl ScheduledPromptDomainError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status,
            retryable: false,
        }
    }
}

impl DiagnosticError for ScheduledPromptDomainError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "ScheduledPromptDomainError",
            code: Some(&self.code),
        }
    }
}

pub fn scheduled_prompt_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<PublicRefusal<'a>> {
    let domain = error.downcast_ref::<ScheduledPromptDomainError>()?;
    Some(PublicRefusal {
        status: domain.status,
        code: &domain.code,
        message: &domain.message,
        retryable: domain.retryable,
    })
}

fn normalize_revision(value: &Value) -> Option<u64> {
    as_number(value)
        .and_then(JsSafeU64::from_f64)
        .map(JsSafeU64::get)
}

fn with_legacy_preamble_choice(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(target) = value.get_mut("target").and_then(Value::as_object_mut)
        && target.get("type").and_then(Value::as_str) == Some("new-chat")
    {
        target.insert("preambleChoice".into(), json!({"mode": "defaults"}));
    }
    value
}

fn normalize_legacy_scheduled_prompt(value: &Value, version: u64) -> Option<ScheduledPrompt> {
    let value = with_legacy_preamble_choice(value);
    let raw = value.as_object()?;
    let schedule = raw.get("schedule")?.as_object()?;
    if schedule.get("type").and_then(Value::as_str) != Some("recurring") {
        return normalize_scheduled_prompt(&value);
    }
    let converted = |field, minutes_per_unit, maximum| {
        let interval = normalize_revision(schedule.get(field)?)?;
        if !(1..=maximum).contains(&interval) {
            return None;
        }
        let mut converted = raw.clone();
        converted.insert(
            "schedule".into(),
            json!({
                "type": "recurring",
                "nextRunAt": schedule.get("nextRunAt")?,
                "intervalMinutes": interval * minutes_per_unit,
                "endAt": schedule.get("endAt")?,
            }),
        );
        normalize_scheduled_prompt(&Value::Object(converted))
    };
    converted("intervalHours", 60, 3650 * 24).or_else(|| {
        if version == 1 {
            converted("intervalDays", 1440, 3650)
        } else {
            None
        }
    })
}

fn normalize_file(
    value: &Value,
    unicode_probe: Option<&Value>,
) -> Result<NormalizedScheduledPromptsFile> {
    let Some(raw) = value.as_object() else {
        return Ok(NormalizedScheduledPromptsFile {
            invalid_container_shape: true,
            ..Default::default()
        });
    };
    let version = raw.get("version");
    let Some(source_version @ 1..=FILE_VERSION) = version.and_then(normalize_revision) else {
        let version = version.map_or(ErrorInput::Undefined, ErrorInput::Json);
        return Err(format!(
            "Unsupported scheduled-prompts.json version: {}",
            js_string(version)
        )
        .into());
    };
    let revision = raw.get("revision").and_then(normalize_revision);
    let entries = raw.get("prompts").and_then(Value::as_array);
    fn grants<T: serde::de::DeserializeOwned>(
        raw: Option<&Value>,
        unreadable: &mut HashSet<String>,
    ) -> Result<BTreeMap<String, T>> {
        let mut result = BTreeMap::new();
        if let Some(raw) = raw {
            for (id, value) in raw.as_object().ok_or(INVALID_STORED_WORKFLOW_CONSENT)? {
                match garcon_js::json::from_str(&garcon_js::json::stringify(value)) {
                    Ok(grant) => {
                        result.insert(id.clone(), grant);
                    }
                    Err(_) => {
                        unreadable.insert(id.clone());
                    }
                }
            }
        }
        Ok(result)
    }
    let mut unreadable = HashSet::new();
    let mut workflow_prompts =
        grants::<WorkflowPromptGrant>(raw.get("workflowPrompts"), &mut unreadable)?;
    let mut workflow_grants =
        grants::<WorkflowScheduleGrant>(raw.get("workflowGrants"), &mut unreadable)?;
    for id in &unreadable {
        workflow_prompts.remove(id);
        workflow_grants.remove(id);
    }
    let mut seen = HashSet::new();
    let mut prompts = Vec::new();
    let mut ignored_prompt_count = unreadable.len();
    let mut disabled_prompt_ids = Vec::new();
    let probed_entries = unicode_probe
        .and_then(|probe| probe.get("prompts"))
        .and_then(Value::as_array);
    for (index, entry) in entries.into_iter().flatten().enumerate() {
        if entry
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| unreadable.contains(id))
        {
            continue;
        }
        let workflow_created = match entry.get("workflowCreated") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => return Err(INVALID_STORED_WORKFLOW_CONSENT.into()),
        };
        let prompt = match source_version {
            1 | 2 => normalize_legacy_scheduled_prompt(entry, source_version),
            3 => normalize_scheduled_prompt(&with_legacy_preamble_choice(entry)),
            _ => normalize_scheduled_prompt(entry),
        };
        if let Some(mut prompt) = prompt
            && seen.insert(prompt.id.clone())
        {
            if workflow_created && !workflow_prompts.contains_key(&prompt.id) {
                return Err(INVALID_STORED_WORKFLOW_CONSENT.into());
            }
            let altered = probed_entries
                .and_then(|probed| probed.get(index))
                .is_some_and(|probed| probed.get("prompt") != entry.get("prompt"));
            if prompt.enabled && altered {
                prompt.enabled = false;
                disabled_prompt_ids.push(prompt.id.clone());
            }
            prompts.push(prompt);
        } else if workflow_created {
            return Err(INVALID_STORED_WORKFLOW_CONSENT.into());
        } else {
            ignored_prompt_count += 1;
        }
    }
    if workflow_grants.len() > MAX_WORKFLOW_SCHEDULES
        || workflow_grants.iter().any(|(id, grant)| {
            !prompts
                .iter()
                .any(|prompt| prompt.id == *id && grant.matches(prompt))
        })
        || workflow_prompts.len() > MAX_WORKFLOW_SCHEDULES
        || workflow_prompts.iter().any(|(id, grant)| {
            !prompts
                .iter()
                .any(|prompt| prompt.id == *id && grant.matches(prompt))
        })
        || prompts.iter().any(|prompt| {
            matches!(prompt.target, ScheduledPromptTarget::PublishedWorkflow(_))
                && !workflow_grants.contains_key(&prompt.id)
        })
    {
        return Err(INVALID_STORED_WORKFLOW_CONSENT.into());
    }
    Ok(NormalizedScheduledPromptsFile {
        file: writer::ScheduledPromptsFile {
            version: FILE_VERSION,
            revision: revision.unwrap_or(0),
            prompts,
            workflow_grants,
            workflow_prompts,
        },
        source_version,
        ignored_prompt_count,
        dropped_grants: !unreadable.is_empty(),
        invalid_container_shape: (raw.contains_key("revision") && revision.is_none())
            || (raw.contains_key("prompts") && entries.is_none()),
        disabled_prompt_ids,
    })
}

async fn read_file(file_path: &Path) -> Result<(NormalizedScheduledPromptsFile, Option<Vec<u8>>)> {
    let source = match fs::read(file_path).await {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((Default::default(), None));
        }
        Err(error) => return Err(error.into()),
    };
    let text = String::from_utf8_lossy(&source);
    let subject = file_name_text(file_path);
    let value = parse_stored_json(&text, &subject)?;
    let probe = if any_prompt_holds_a_replacement_character(&value) {
        let probe_text = match text {
            Cow::Borrowed(text) => Cow::Borrowed(text),
            Cow::Owned(_) => {
                let mut text = String::with_capacity(source.len());
                for chunk in source.utf8_chunks() {
                    text.push_str(chunk.valid());
                    if !chunk.invalid().is_empty() {
                        text.push('\u{ffff}');
                    }
                }
                Cow::Owned(text)
            }
        };
        Some(
            parse_replacing_lone_surrogates_with(&probe_text, LONE_SURROGATE_PROBE)
                .map_err(|_| MalformedStoredJsonError { subject })?,
        )
    } else {
        None
    };
    Ok((normalize_file(&value, probe.as_ref())?, Some(source)))
}

fn any_prompt_holds_a_replacement_character(value: &Value) -> bool {
    value
        .get("prompts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("prompt").and_then(Value::as_str))
        .any(|prompt| prompt.contains('\u{fffd}'))
}

async fn find_existing_backup(
    file_path: &Path,
    source: &[u8],
    version: u64,
) -> io::Result<Option<PathBuf>> {
    let mut prefix = file_path.file_name().unwrap_or_default().to_os_string();
    prefix.push(format!(".v{version}-backup-"));
    let prefix = prefix.as_encoded_bytes();
    let mut entries = fs::read_dir(containing_dir(file_path)).await?;
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(suffix) = name
            .as_encoded_bytes()
            .strip_prefix(prefix)
            .and_then(|suffix| str::from_utf8(suffix).ok())
        else {
            continue;
        };
        let sort_key = suffix.to_owned();
        names.push((name, sort_key));
    }
    names.sort_by(|(_, left), (_, right)| right.encode_utf16().cmp(left.encode_utf16()));
    for (name, _) in names {
        let path = file_path.with_file_name(name);
        if let Ok(metadata) = fs::symlink_metadata(&path).await
            && metadata.is_file()
            && metadata.len() == source.len() as u64
            && private_backup(&metadata)
            && fs::read(&path).await.is_ok_and(|bytes| bytes == source)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn private_backup(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

async fn backup_file(
    file_path: &Path,
    source: &[u8],
    version: u64,
    now_ms: i64,
    uuid: Uuid,
) -> Result<PathBuf> {
    if let Some(path) = find_existing_backup(file_path, source, version).await? {
        return Ok(path);
    }
    let timestamp = to_iso_string(now_ms)?.replace(['-', ':', '.'], "");
    let mut path = OsString::from(file_path.as_os_str());
    path.push(format!(
        ".v{version}-backup-{timestamp}-{}",
        &uuid.simple().to_string()[..8]
    ));
    let path = PathBuf::from(path);
    let mut candidate = private_file::async_file_options()
        .write(true)
        .create_new(true)
        .open(&path)
        .await?;
    let written = async {
        candidate.write_all(source).await?;
        candidate.flush().await?;
        candidate.sync_all().await?;
        drop(candidate);
        sync_directory(containing_dir(file_path)).await
    }
    .await;
    if let Err(error) = written {
        let _ = fs::remove_file(&path).await;
        return Err(error.into());
    }
    Ok(path)
}

fn not_found() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "SCHEDULED_PROMPT_NOT_FOUND",
        "Scheduled prompt not found",
        404,
    )
}

fn plural_suffix(count: i64) -> &'static str {
    if count == 1 { "" } else { "s" }
}

pub fn next_run_at(schedule: &ScheduledPromptSchedule) -> &str {
    match schedule {
        ScheduledPromptSchedule::Once(schedule) => &schedule.next_run_at,
        ScheduledPromptSchedule::Recurring(schedule) => &schedule.next_run_at,
    }
}

#[derive(Default)]
pub struct ScheduledPromptStoreOptions {
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
}

use crate::error::{StoreError, StoreResult};
pub use garcon_base::json_file_store::AtomicWriteFailure as ScheduledPromptWriteError;

#[async_trait::async_trait(?Send)]
impl<C: Clock, G: Fn() -> Uuid> writer::ScheduledPromptWriter for JsonFileStore<C, G> {
    async fn write(
        &self,
        path: &Path,
        file: &writer::ScheduledPromptsFile,
    ) -> std::result::Result<(), ScheduledPromptWriteError> {
        self.write_json(path, file).await
    }
}

pub struct ScheduledPromptStore {
    file_path: PathBuf,
    lock: KeyedLock,
    persistence: Persistence,
    file: RefCell<writer::ScheduledPromptsFile>,
    durability_unknown: Cell<bool>,
    confirmed_providers: RefCell<Vec<String>>,
    uncertain_providers: RefCell<HashSet<String>>,
    uncertain_workflow_executors: RefCell<HashSet<String>>,
    options: ScheduledPromptStoreOptions,
    writer: Rc<dyn writer::ScheduledPromptWriter>,
    clock: Rc<dyn Clock>,
}

impl ScheduledPromptStore {
    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub fn new(
        workspace: impl AsRef<Path>,
        options: ScheduledPromptStoreOptions,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self::build(workspace, options, clock, Rc::new(JsonFileStore::default()))
    }

    #[cfg(feature = "test-support")]
    pub fn with_writer(
        workspace: impl AsRef<Path>,
        options: ScheduledPromptStoreOptions,
        clock: Rc<dyn Clock>,
        writer: Rc<dyn writer::ScheduledPromptWriter>,
    ) -> Self {
        Self::build(workspace, options, clock, writer)
    }

    fn build(
        workspace: impl AsRef<Path>,
        options: ScheduledPromptStoreOptions,
        clock: Rc<dyn Clock>,
        writer: Rc<dyn writer::ScheduledPromptWriter>,
    ) -> Self {
        Self {
            file_path: workspace.as_ref().join(FILE_NAME),
            lock: KeyedLock::new(),
            persistence: Persistence::default(),
            file: RefCell::default(),
            durability_unknown: Cell::new(false),
            confirmed_providers: RefCell::default(),
            uncertain_providers: RefCell::default(),
            uncertain_workflow_executors: RefCell::default(),
            options,
            writer,
            clock,
        }
    }

    pub async fn init(&self) -> Result<()> {
        let (loaded, source) = read_file(&self.file_path).await?;
        self.initialize_providers(&loaded.file);
        let migrated = loaded.source_version != FILE_VERSION;
        let backup =
            if migrated || loaded.ignored_prompt_count != 0 || loaded.invalid_container_shape {
                let bytes = source
                    .as_deref()
                    .ok_or("scheduled-prompts.json source is unavailable for backup")?;
                let path = backup_file(
                    &self.file_path,
                    bytes,
                    loaded.source_version,
                    SystemClock.now_ms(),
                    Uuid::new_v4(),
                )
                .await?;
                format!(" Original file backed up to {}.", path.display())
            } else {
                String::new()
            };
        let logger = create_logger("scheduled-prompts");
        if loaded.invalid_container_shape {
            logger.warn(&format!(
                "Found invalid scheduled-prompts.json container data while loading.{backup}"
            ));
        }
        if loaded.ignored_prompt_count != 0 {
            let count = loaded.ignored_prompt_count;
            let plural = plural_suffix(count as i64);
            logger.warn(&format!("Ignored {count} invalid or duplicate scheduled prompt record{plural} while loading scheduled-prompts.json.{backup}"));
        }
        for id in &loaded.disabled_prompt_ids {
            logger.warn(&format!("Disabled scheduled prompt {id}: malformed Unicode in its stored prompt would be replaced with U+FFFD. Edit the prompt and enable it again."));
        }
        if migrated || loaded.dropped_grants {
            self.write(&loaded.file).await?;
        }
        if migrated {
            logger.info(&format!("Migrated scheduled-prompts.json from version {} to version {FILE_VERSION}.{backup}", loaded.source_version));
        }
        self.file.replace(loaded.file);
        self.uncertain_workflow_executors.borrow_mut().clear();
        self.durability_unknown.set(false);
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.file.borrow().revision
    }

    pub fn count_matching(&self, matches: impl Fn(&ScheduledPrompt) -> bool) -> usize {
        self.file
            .borrow()
            .prompts
            .iter()
            .filter(|prompt| matches(prompt))
            .count()
    }

    pub fn list(&self) -> Vec<ScheduledPrompt> {
        self.file.borrow().prompts.clone()
    }

    pub fn summary(&self) -> Result<ScheduledPromptsSummary> {
        let file = self.file.borrow();
        if file.prompts.len() > SCHEDULED_PROMPT_MAX_COUNT {
            return Err("Scheduled prompt collection exceeds the summary limit".into());
        }
        let mut counts = BTreeMap::<&str, ScheduledPromptCounts>::new();
        for prompt in &file.prompts {
            if let ScheduledPromptTarget::ExistingChat(chat) = &prompt.target {
                if chat.chat_id.len() > SCHEDULED_PROMPT_CHAT_ID_MAX_BYTES {
                    return Err("Scheduled prompt chat ID exceeds the summary limit".into());
                }
                let group = counts.entry(&chat.chat_id).or_default();
                group.total += 1;
                group.enabled += usize::from(prompt.enabled);
            }
        }
        Ok(ScheduledPromptsSummary {
            revision: file.revision,
            by_chat_id: counts
                .into_iter()
                .map(|(id, group)| (id.to_owned(), group))
                .collect(),
        })
    }

    pub fn positions_for_chat(&self, chat_id: &str, id: Option<&str>) -> Vec<usize> {
        self.file.borrow().prompts.iter().enumerate()
            .filter(|(_, prompt)| id.is_none_or(|id| prompt.id == id))
            .filter(|(_, prompt)| matches!(&prompt.target, ScheduledPromptTarget::ExistingChat(target) if target.chat_id == chat_id))
            .map(|(position, _)| position)
            .collect()
    }

    pub fn project_at<T>(
        &self,
        revision: u64,
        position: usize,
        project: impl FnOnce(&ScheduledPrompt) -> T,
    ) -> Option<T> {
        let file = self.file.borrow();
        if file.revision != revision {
            return None;
        }
        file.prompts.get(position).map(project)
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.confirmed_providers
            .borrow()
            .iter()
            .any(|candidate| candidate == id)
            || self.uncertain_providers.borrow().contains(id)
    }

    pub fn get(&self, id: &str) -> Option<ScheduledPrompt> {
        self.file
            .borrow()
            .prompts
            .iter()
            .find(|prompt| prompt.id == id)
            .cloned()
    }

    pub fn is_durable(&self) -> bool {
        !self.durability_unknown.get()
    }

    fn require_durable_schedules(&self) -> Result<()> {
        if self.durability_unknown.get() {
            return Err(ScheduledPromptDomainError::new(
                "SCHEDULED_PROMPT_STORAGE_UNAVAILABLE",
                "Scheduled prompt durability is unknown. Restart the controller before changing or dispatching schedules.",
                503,
            ).into());
        }
        Ok(())
    }

    pub fn paused_workflow_schedules(&self, definition_id: &str) -> Result<Option<usize>> {
        self.require_durable_schedules()?;
        let mut paused = 0;
        for prompt in &self.file.borrow().prompts {
            if matches!(&prompt.target, ScheduledPromptTarget::PublishedWorkflow(target) if target.definition_id == definition_id)
            {
                if prompt.enabled {
                    return Ok(None);
                }
                paused += 1;
            }
        }
        Ok(Some(paused))
    }

    pub fn references_workflow_executor(&self, id: &str) -> bool {
        workflow_executors(&self.file.borrow()).any(|executor| executor == id)
            || self.uncertain_workflow_executors.borrow().contains(id)
    }

    pub fn workflow_grant(&self, id: &str) -> Option<WorkflowScheduleGrant> {
        self.file.borrow().workflow_grants.get(id).cloned()
    }

    pub fn has_workflow_grant(&self, id: &str) -> bool {
        self.file.borrow().workflow_grants.contains_key(id)
    }

    pub fn has_pending_workflow_start(&self, id: &str) -> bool {
        self.file
            .borrow()
            .workflow_grants
            .get(id)
            .is_some_and(|grant| grant.pending_slot.is_some())
    }

    pub fn has_workflow_prompt(&self, id: &str) -> bool {
        self.file.borrow().workflow_prompts.contains_key(id)
    }

    pub async fn create_workflow_prompt(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
        grant: WorkflowPromptGrant,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.create_entry(prompt, expected_revision, None, Some(grant), admit)
            .await
    }

    pub async fn create(&self, prompt: ScheduledPrompt, expected_revision: u64) -> Result<()> {
        self.create_checked(prompt, expected_revision, || Ok(()))
            .await
    }

    pub async fn create_checked(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.create_entry(prompt, expected_revision, None, None, admit)
            .await
    }

    pub async fn create_workflow(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
        grant: WorkflowScheduleGrant,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.create_entry(prompt, expected_revision, Some(grant), None, admit)
            .await
    }

    pub async fn update_workflow(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
        expected_workflow_revision: u32,
        grant: WorkflowScheduleGrant,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.mutate(Some(expected_revision), &[], &[], |draft| {
            let index = check_workflow_update(draft, &prompt, expected_workflow_revision, &grant)?;
            admit()?;
            draft.workflow_grants.insert(prompt.id.clone(), grant);
            draft.prompts[index] = prompt;
            Ok((true, ()))
        })
        .await
    }

    async fn create_entry(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
        grant: Option<WorkflowScheduleGrant>,
        workflow_prompt: Option<WorkflowPromptGrant>,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.mutate(Some(expected_revision), &[], &[], |draft| {
            if draft.prompts.len() >= SCHEDULED_PROMPT_MAX_COUNT {
                return Err(ScheduledPromptDomainError::new(
                    "SCHEDULED_PROMPT_LIMIT_REACHED",
                    format!(
                        "A maximum of {SCHEDULED_PROMPT_MAX_COUNT} scheduled prompts is allowed"
                    ),
                    409,
                )
                .into());
            }
            if let Some(grant) = workflow_prompt {
                if !grant.matches(&prompt) || draft.workflow_prompts.len() >= MAX_WORKFLOW_SCHEDULES
                {
                    return Err(workflow_consent_error().into());
                }
                draft.workflow_prompts.insert(prompt.id.clone(), grant);
            }
            if draft.prompts.iter().any(|entry| entry.id == prompt.id) {
                return Err(ScheduledPromptDomainError::new(
                    "SCHEDULED_PROMPT_ALREADY_EXISTS",
                    "Scheduled prompt already exists",
                    409,
                )
                .into());
            }
            match grant {
                Some(grant)
                    if grant.matches(&prompt)
                        && draft.workflow_grants.len() < MAX_WORKFLOW_SCHEDULES =>
                {
                    draft.workflow_grants.insert(prompt.id.clone(), grant);
                }
                Some(_) => return Err(workflow_consent_error().into()),
                None if matches!(prompt.target, ScheduledPromptTarget::PublishedWorkflow(_)) => {
                    return Err(workflow_consent_error().into());
                }
                None => {}
            }
            admit()?;
            draft.prompts.push(prompt);
            Ok((true, ()))
        })
        .await
    }

    pub async fn replace(
        &self,
        prompt: ScheduledPrompt,
        expected_revision: u64,
    ) -> Result<ScheduledPrompt> {
        self.replace_checked(prompt, expected_revision, || Ok(()))
            .await
    }

    pub async fn replace_checked(
        &self,
        mut prompt: ScheduledPrompt,
        expected_revision: u64,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<ScheduledPrompt> {
        self.mutate(Some(expected_revision), &[], &[], |draft| {
            admit()?;
            check_replacement_grant(draft, &prompt)?;
            let previous = draft
                .prompts
                .iter_mut()
                .find(|entry| entry.id == prompt.id)
                .ok_or_else(not_found)?;
            prompt.created_at.clone_from(&previous.created_at);
            *previous = prompt.clone();
            Ok((true, prompt))
        })
        .await
    }

    pub async fn remove(&self, id: &str, expected_revision: u64) -> Result<ScheduledPrompt> {
        self.remove_checked(id, expected_revision, || Ok(())).await
    }

    pub async fn remove_checked(
        &self,
        id: &str,
        expected_revision: u64,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<ScheduledPrompt> {
        self.mutate(Some(expected_revision), &[], &[], |draft| {
            admit()?;
            let index = draft
                .prompts
                .iter()
                .position(|entry| entry.id == id)
                .ok_or_else(not_found)?;
            draft.workflow_grants.remove(id);
            draft.workflow_prompts.remove(id);
            Ok((true, draft.prompts.remove(index)))
        })
        .await
    }

    pub async fn restore(&self, prompt: ScheduledPrompt) -> Result<()> {
        let (executors, providers) = match &prompt.target {
            ScheduledPromptTarget::ExistingChat(_)
            | ScheduledPromptTarget::PublishedWorkflow(_) => (vec![], vec![]),
            ScheduledPromptTarget::NewChat(target) => (
                vec![effective_executor_id(target.executor_id.as_deref())],
                target.api_provider_id.iter().cloned().collect(),
            ),
        };
        self.mutate(None, &executors, &providers, |draft| {
            check_replacement_grant(draft, &prompt)?;
            if let Some(previous) = draft.prompts.iter_mut().find(|entry| entry.id == prompt.id) {
                *previous = prompt;
            } else {
                draft.prompts.push(prompt);
            }
            Ok((true, ()))
        })
        .await
    }

    pub async fn reorder(&self, ordered_ids: &[String], expected_revision: u64) -> Result<()> {
        self.mutate(Some(expected_revision), &[], &[], |draft| {
            draft.prompts = reordered_by_id(&draft.prompts, ordered_ids, |prompt| &prompt.id)
                .ok_or_else(|| {
                    ScheduledPromptDomainError::new(
                        "SCHEDULED_PROMPT_VALIDATION_FAILED",
                        "orderedPromptIds must contain every current prompt exactly once",
                        400,
                    )
                })?;
            Ok((true, ()))
        })
        .await
    }

    pub async fn claim_occurrence(
        &self,
        id: &str,
        expected_run_at: &str,
    ) -> Result<Option<OccurrenceClaim>> {
        self.claim_occurrence_if(id, expected_run_at, || true).await
    }

    pub async fn claim_occurrence_if(
        &self,
        id: &str,
        expected_run_at: &str,
        eligible: impl FnOnce() -> bool,
    ) -> Result<Option<OccurrenceClaim>> {
        self.mutate(None, &[], &[], |draft| {
            if !eligible() {
                return Ok((false, None));
            }
            let Some(index) = draft.prompts.iter().position(|prompt| {
                prompt.id == id
                    && prompt.enabled
                    && next_run_at(&prompt.schedule) == expected_run_at
            }) else {
                return Ok((false, None));
            };
            let prompt = &mut draft.prompts[index];
            let scheduled_prompt = prompt.clone();
            let workflow_prompt = draft.workflow_prompts.get(id).cloned();
            let workflow_grant = draft.workflow_grants.get_mut(id);
            let final_firing =
                if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut prompt.target {
                    let Some(grant) = workflow_grant else {
                        return Err(workflow_consent_error().into());
                    };
                    if !grant.matches(&scheduled_prompt) {
                        return Err(workflow_consent_error().into());
                    }
                    if grant.pending_slot.is_some() {
                        return Ok((false, None));
                    }
                    grant.pending_slot = Some(expected_run_at.to_owned());
                    target.remaining_firings -= 1;
                    target.remaining_firings == 0
                } else {
                    false
                };
            let mut next_scheduled_prompt = None;
            if !final_firing
                && let ScheduledPromptSchedule::Recurring(schedule) = &mut prompt.schedule
            {
                let run_ms = parse_iso_timestamp(&schedule.next_run_at).ok_or(InvalidTimeValue)?;
                let next = to_iso_string(
                    run_ms + schedule.interval_minutes as i64 * MINUTE.as_millis() as i64,
                )?;
                if schedule.end_at.as_ref().is_none_or(|end| &next <= end) {
                    schedule.next_run_at = next;
                    prompt.updated_at = to_iso_string(self.clock.now_ms())?;
                    next_scheduled_prompt = Some(prompt.clone());
                }
            }
            if next_scheduled_prompt.is_none() {
                if matches!(prompt.target, ScheduledPromptTarget::PublishedWorkflow(_)) {
                    prompt.enabled = false;
                    prompt.updated_at = to_iso_string(self.clock.now_ms())?;
                } else {
                    draft.prompts.remove(index);
                    draft.workflow_prompts.remove(id);
                }
            }
            Ok((
                true,
                Some(OccurrenceClaim {
                    scheduled_prompt,
                    next_scheduled_prompt,
                    workflow_grant: draft.workflow_grants.get(id).cloned(),
                    workflow_prompt,
                }),
            ))
        })
        .await
    }

    pub async fn settle_workflow_occurrence(
        &self,
        id: &str,
        slot: &str,
        settlement: WorkflowOccurrenceSettlement,
    ) -> Result<()> {
        self.mutate(None, &[], &[], |draft| {
            let Some(grant) = draft.workflow_grants.get_mut(id) else {
                return Ok((false, ()));
            };
            if grant.pending_slot.as_deref() != Some(slot) {
                return Ok((false, ()));
            }
            if !matches!(settlement, WorkflowOccurrenceSettlement::Unknown) {
                grant.pending_slot = None;
            }
            if !matches!(settlement, WorkflowOccurrenceSettlement::Committed)
                && let Some(prompt) = draft.prompts.iter_mut().find(|prompt| prompt.id == id)
            {
                prompt.enabled = false;
                prompt.updated_at = to_iso_string(self.clock.now_ms())?;
            }
            Ok((true, ()))
        })
        .await
    }

    pub async fn pause_workflow_schedules(
        &self,
        definition_ids: &HashSet<String>,
    ) -> Result<Vec<String>> {
        self.mutate(None, &[], &[], |draft| {
            let mut paused = Vec::new();
            for prompt in &mut draft.prompts {
                if prompt.enabled
                    && matches!(
                        &prompt.target,
                        ScheduledPromptTarget::PublishedWorkflow(target)
                            if definition_ids.contains(&target.definition_id)
                    )
                {
                    prompt.enabled = false;
                    prompt.updated_at = to_iso_string(self.clock.now_ms())?;
                    paused.push(prompt.id.clone());
                }
            }
            Ok((!paused.is_empty(), paused))
        })
        .await
    }

    pub async fn reconcile_missed(
        &self,
        now_ms: i64,
        include_current_minute: bool,
    ) -> Result<ReconciliationResult> {
        self.reconcile_missed_checked(now_ms, include_current_minute, || Ok(()))
            .await
    }

    pub async fn reconcile_missed_checked(
        &self,
        now_ms: i64,
        include_current_minute: bool,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<ReconciliationResult> {
        let minute_ms = MINUTE.as_millis() as i64;
        let minute = now_ms.div_euclid(minute_ms) * minute_ms;
        enum Action {
            Keep,
            DisablePending,
            Missed,
        }
        let action = |prompt: &ScheduledPrompt| {
            if !prompt.enabled {
                return Action::Keep;
            }
            if self.has_pending_workflow_start(&prompt.id) {
                return if include_current_minute {
                    Action::DisablePending
                } else {
                    Action::Keep
                };
            }
            if parse_iso_timestamp(next_run_at(&prompt.schedule)).is_some_and(|run_ms| {
                run_ms < minute || (include_current_minute && run_ms == minute)
            }) {
                Action::Missed
            } else {
                Action::Keep
            }
        };
        self.mutate_with_preflight(None, &[], &[], || {
            admit()?;
            let unchanged = self.file.borrow().prompts.iter().all(|prompt| matches!(action(prompt), Action::Keep));
            Ok(unchanged.then_some(ReconciliationResult { changed: false, events: Vec::new() }))
        }, |draft| {
            let mut events = Vec::new();
            let mut disabled_pending = false;
            let mut next_prompts = Vec::with_capacity(draft.prompts.len());
            for mut prompt in std::mem::take(&mut draft.prompts) {
                match action(&prompt) {
                    Action::Keep => {
                        next_prompts.push(prompt);
                        continue;
                    }
                    Action::DisablePending => {
                        prompt.enabled = false;
                        prompt.updated_at = to_iso_string(now_ms)?;
                        disabled_pending = true;
                        next_prompts.push(prompt);
                        continue;
                    }
                    Action::Missed => {}
                }
                let (keep, message) = match &mut prompt.schedule {
                    ScheduledPromptSchedule::Once(schedule) => (false, format!(
                        "Removed missed one-off prompt scheduled for {}.", schedule.next_run_at
                    )),
                    ScheduledPromptSchedule::Recurring(schedule) => {
                        let run_ms =
                            parse_iso_timestamp(&schedule.next_run_at).ok_or(InvalidTimeValue)?;
                        let interval_ms = schedule.interval_minutes as i64 * minute_ms;
                        let elapsed_ms = minute - run_ms;
                        let count = if include_current_minute {
                            elapsed_ms / interval_ms + 1
                        } else {
                            (elapsed_ms + interval_ms - 1) / interval_ms
                        };
                        let next = to_iso_string(run_ms + count * interval_ms)?;
                        let plural = plural_suffix(count);
                        if schedule.end_at.as_ref().is_some_and(|end| &next > end) {
                            (false, format!("Removed recurring prompt after skipping {count} missed occurrence{plural}."))
                        } else {
                            let message = format!("Skipped {count} missed occurrence{plural}; next run is {next}.");
                            schedule.next_run_at = next;
                            prompt.updated_at = to_iso_string(now_ms)?;
                            (true, message)
                        }
                    }
                };
                events.push(ReconciliationEvent {
                    scheduled_prompt_id: prompt.id.clone(),
                    prompt_label: scheduled_prompt_label(&prompt.prompt),
                    message,
                });
                if keep {
                    next_prompts.push(prompt);
                } else {
                    draft.workflow_grants.remove(&prompt.id);
                    draft.workflow_prompts.remove(&prompt.id);
                }
            }
            let changed = disabled_pending || !events.is_empty();
            draft.prompts = next_prompts;
            Ok((changed, ReconciliationResult { changed, events }))
        }).await
    }

    async fn mutate<T>(
        &self,
        expected_revision: Option<u64>,
        inherited_executors: &[String],
        inherited_providers: &[String],
        change: impl FnOnce(&mut writer::ScheduledPromptsFile) -> Result<(bool, T)>,
    ) -> Result<T> {
        self.mutate_with_preflight(
            expected_revision,
            inherited_executors,
            inherited_providers,
            || Ok(None),
            change,
        )
        .await
    }

    async fn mutate_with_preflight<T>(
        &self,
        expected_revision: Option<u64>,
        inherited_executors: &[String],
        inherited_providers: &[String],
        preflight: impl FnOnce() -> Result<Option<T>>,
        change: impl FnOnce(&mut writer::ScheduledPromptsFile) -> Result<(bool, T)>,
    ) -> Result<T> {
        self.persistence
            .run_exclusive(&self.lock, WRITE_LOCK, || async {
                self.require_durable_schedules()?;
                if let Some(result) = preflight()? {
                    return Ok(result);
                }
                let mut draft = self.file.borrow().clone();
                if expected_revision.is_some_and(|expected| expected != draft.revision) {
                    let mut error = ScheduledPromptDomainError::new(
                        "SCHEDULED_PROMPT_REVISION_CONFLICT",
                        "Scheduled prompts changed; refresh and try again",
                        409,
                    );
                    error.retryable = true;
                    return Err(error.into());
                }
                let (changed, result) = change(&mut draft)?;
                if changed {
                    draft.revision = (draft.revision as f64 + 1.0) as u64;
                    self.publish(draft, inherited_executors, inherited_providers)
                        .await?;
                }
                Ok(result)
            })
            .await?
    }

    pub fn retain_executors(
        &self,
        next: &[String],
        previous: &[String],
    ) -> Result<Option<ReferenceLease>> {
        self.options
            .retain_executor_references
            .as_ref()
            .map(|retain| retain(next, previous))
            .transpose()
            .map_err(StoreError::from)
    }

    pub fn retain_providers(
        &self,
        next: &[String],
        previous: &[String],
    ) -> Result<Option<ReferenceLease>> {
        self.options
            .retain_provider_references
            .as_ref()
            .map(|retain| retain(next, previous))
            .transpose()
            .map_err(StoreError::from)
    }

    async fn publish(
        &self,
        draft: writer::ScheduledPromptsFile,
        inherited_executors: &[String],
        inherited_providers: &[String],
    ) -> Result<()> {
        let mut previous_executors = schedule_executors(&self.file.borrow());
        previous_executors.extend_from_slice(inherited_executors);
        let _executors = self.retain_executors(&schedule_executors(&draft), &previous_executors)?;
        let providers = schedule_providers(&draft);
        let mut previous_providers = self.confirmed_providers.borrow().clone();
        previous_providers.extend(self.uncertain_providers.borrow().iter().cloned());
        previous_providers.extend_from_slice(inherited_providers);
        let _providers = self.retain_providers(&providers, &previous_providers)?;
        if let Err(error) = self.write(&draft).await {
            if error.renamed {
                self.uncertain_providers.borrow_mut().extend(providers);
                self.uncertain_workflow_executors
                    .borrow_mut()
                    .extend(workflow_executors(&draft));
            }
            return Err(error.into());
        }
        self.initialize_providers(&draft);
        self.file.replace(draft);
        Ok(())
    }

    fn initialize_providers(&self, file: &writer::ScheduledPromptsFile) {
        self.confirmed_providers.replace(schedule_providers(file));
        self.uncertain_providers.borrow_mut().clear();
    }

    async fn write(
        &self,
        file: &writer::ScheduledPromptsFile,
    ) -> std::result::Result<(), ScheduledPromptWriteError> {
        self.writer
            .write(&self.file_path, file)
            .await
            .inspect_err(|error| {
                if error.renamed {
                    self.durability_unknown.set(true);
                }
            })
    }
}

fn new_chat_targets(
    file: &writer::ScheduledPromptsFile,
) -> impl Iterator<Item = &garcon_contract::scheduled_prompts::NewChatScheduledPromptTarget> {
    file.prompts
        .iter()
        .filter_map(|prompt| match &prompt.target {
            ScheduledPromptTarget::NewChat(target) => Some(target.as_ref()),
            ScheduledPromptTarget::ExistingChat(_)
            | ScheduledPromptTarget::PublishedWorkflow(_) => None,
        })
}

fn schedule_executors(file: &writer::ScheduledPromptsFile) -> Vec<String> {
    new_chat_targets(file)
        .map(|target| effective_executor_id(target.executor_id.as_deref()))
        .chain(workflow_executors(file))
        .collect()
}

fn workflow_executors(file: &writer::ScheduledPromptsFile) -> impl Iterator<Item = String> + '_ {
    file.workflow_grants
        .values()
        .flat_map(|grant| grant.executors.iter().cloned())
        .chain(
            file.workflow_prompts
                .values()
                .map(|grant| grant.executor_id.clone()),
        )
}

fn schedule_providers(file: &writer::ScheduledPromptsFile) -> Vec<String> {
    new_chat_targets(file)
        .filter_map(|target| target.api_provider_id.as_ref())
        .filter(|id| !id.is_empty())
        .cloned()
        .chain(
            file.workflow_prompts
                .values()
                .filter_map(|grant| grant.api_provider_id.clone()),
        )
        .chain(
            file.workflow_grants
                .values()
                .flat_map(|grant| grant.providers.iter().cloned()),
        )
        .collect()
}

fn workflow_consent_error() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "WORKFLOW_VALIDATION_FAILED",
        "Workflow schedules require a valid, finite stored browser consent.",
        400,
    )
}

fn workflow_update_error() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "WORKFLOW_VALIDATION_FAILED",
        "Workflow schedule updates must preserve the stored identity, cadence, firing allowance, and outstanding anchor.",
        400,
    )
}

fn workflow_update_conflict() -> ScheduledPromptDomainError {
    let mut error = ScheduledPromptDomainError::new(
        "SCHEDULED_PROMPT_REVISION_CONFLICT",
        "The scheduled workflow save changed; refresh and try again",
        409,
    );
    error.retryable = true;
    error
}

fn workflow_update_pending() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "WORKFLOW_CONFLICT",
        "The workflow schedule has a pending firing; wait for it to settle before updating",
        409,
    )
}

fn check_workflow_update(
    file: &writer::ScheduledPromptsFile,
    prompt: &ScheduledPrompt,
    expected_workflow_revision: u32,
    grant: &WorkflowScheduleGrant,
) -> Result<usize> {
    let (index, stored) = file
        .prompts
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.id == prompt.id)
        .ok_or_else(not_found)?;
    let prior = file
        .workflow_grants
        .get(&prompt.id)
        .ok_or_else(workflow_consent_error)?;
    if !prior.matches(stored) {
        return Err(workflow_consent_error().into());
    }
    let ScheduledPromptTarget::PublishedWorkflow(stored_target) = &stored.target else {
        return Err(workflow_consent_error().into());
    };
    if stored_target.revision != expected_workflow_revision {
        return Err(workflow_update_conflict().into());
    }
    if prior.pending_slot.is_some() {
        return Err(workflow_update_pending().into());
    }
    let ScheduledPromptTarget::PublishedWorkflow(target) = &prompt.target else {
        return Err(workflow_update_error().into());
    };
    if prompt.created_at != stored.created_at
        || prompt.enabled != stored.enabled
        || prompt.name != stored.name
        || prompt.prompt != stored.prompt
        || prompt.schedule != stored.schedule
        || target.definition_id != stored_target.definition_id
        || target.remaining_firings != stored_target.remaining_firings
        || target.remaining_firings == 0
        || target.remaining_firings != grant.config.max_firings
        || matches!(stored.schedule, ScheduledPromptSchedule::Once(_))
            && target.remaining_firings != 1
    {
        return Err(workflow_update_error().into());
    }
    if grant.pending_slot.is_some() || !grant.matches(prompt) {
        return Err(workflow_consent_error().into());
    }
    let anchor_matches = match (&grant.config.schedule, &stored.schedule) {
        (ScheduledPromptScheduleInput::Once(approved), ScheduledPromptSchedule::Once(saved)) => {
            approved.run_at_utc == saved.next_run_at
        }
        (
            ScheduledPromptScheduleInput::Recurring(approved),
            ScheduledPromptSchedule::Recurring(saved),
        ) => approved.first_run_at_utc == saved.next_run_at,
        _ => false,
    };
    if !anchor_matches {
        return Err(workflow_update_error().into());
    }
    Ok(index)
}

fn check_replacement_grant(
    file: &writer::ScheduledPromptsFile,
    prompt: &ScheduledPrompt,
) -> Result<()> {
    if file
        .workflow_prompts
        .get(&prompt.id)
        .is_some_and(|grant| !grant.matches(prompt))
    {
        return Err(workflow_consent_error().into());
    }
    let grant = file.workflow_grants.get(&prompt.id);
    if matches!(prompt.target, ScheduledPromptTarget::PublishedWorkflow(_)) != grant.is_some()
        || grant.is_some_and(|grant| {
            !grant.matches(prompt) || (prompt.enabled && grant.pending_slot.is_some())
        })
    {
        return Err(workflow_consent_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
