use std::{error::Error, path::Path, time::Duration};

use garcon_cases::{CaseError, child_test::run_child_test, replay, unknown};
use garcon_contract::{
    chat_modes::PermissionMode,
    scheduled_prompts::{
        ExistingChatScheduledPromptTarget, PublishedWorkflowScheduledPromptTarget,
        ScheduledPromptBusyBehavior, WorkflowScheduleConfig,
    },
    script_permissions::ScriptPermissions,
};
use garcon_js::clock::ManualClock;
use serde::Deserialize;
use tempfile::TempDir;

use super::writer::{ScheduledPromptWriter, ScheduledPromptsFile};
use super::*;

mod workflow_update;

const CLAIM_TIME: i64 = 1_893_499_200_000;
const FIRST: &str = "2030-01-01T23:59:00.000Z";
const SECOND: &str = "2030-01-02T00:00:00.000Z";

#[derive(Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Step {
    Claim {
        id: String,
        at: String,
    },
    Reconcile {
        at: String,
        #[serde(default)]
        include_current_minute: bool,
    },
    Create {
        prompt: Box<ScheduledPrompt>,
        revision: u64,
    },
    Replace {
        prompt: Box<ScheduledPrompt>,
        revision: u64,
    },
    Remove {
        id: String,
        revision: u64,
    },
    Restore {
        prompt: Box<ScheduledPrompt>,
    },
    Reorder {
        ids: Vec<String>,
        revision: u64,
    },
}

impl Step {
    async fn run(self, store: &ScheduledPromptStore) -> Result<Value> {
        Ok(match self {
            Self::Claim { id, at } => {
                serde_json::to_value(store.claim_occurrence(&id, &at).await?)?
            }
            Self::Reconcile {
                at,
                include_current_minute,
            } => serde_json::to_value(
                store
                    .reconcile_missed(parse_iso_timestamp(&at).unwrap(), include_current_minute)
                    .await?,
            )?,
            Self::Create { prompt, revision } => {
                store.create(*prompt, revision).await?;
                Value::Null
            }
            Self::Replace { prompt, revision } => {
                serde_json::to_value(store.replace(*prompt, revision).await?)?
            }
            Self::Remove { id, revision } => {
                serde_json::to_value(store.remove(&id, revision).await?)?
            }
            Self::Restore { prompt } => {
                store.restore(*prompt).await?;
                Value::Null
            }
            Self::Reorder { ids, revision } => {
                store.reorder(&ids, revision).await?;
                Value::Null
            }
        })
    }
}

fn store(workspace: &TempDir) -> ScheduledPromptStore {
    ScheduledPromptStore::new(
        workspace.path(),
        Default::default(),
        Rc::new(ManualClock::new(CLAIM_TIME)),
    )
}

fn snapshot(store: &ScheduledPromptStore) -> Value {
    json!({ "revision": store.revision(), "prompts": store.list() })
}

async fn run_store_script(input: &Value) -> Result<Value> {
    let workspace = tempfile::tempdir()?;
    let store = store(&workspace);
    if let Some(seed) = input.get("seed") {
        fs::write(
            &store.file_path,
            format!("{}\n", garcon_js::json::stringify(seed)),
        )
        .await?;
    }
    store.init().await?;
    let initial = snapshot(&store);
    let mut steps = Vec::new();
    if let Some(raw_steps) = input.get("steps") {
        let script: Vec<Step> = serde_json::from_value(raw_steps.clone())?;
        for step in script {
            let result = step.run(&store).await;
            let next = snapshot(&store);
            match result {
                Ok(value) => steps.push(json!({"value": value, "snapshot": next})),
                Err(error) => {
                    let StoreError::ScheduledPrompt(domain) = &error else {
                        return Err(error);
                    };
                    steps.push(json!({"error": {
                        "code": domain.code, "message": domain.message,
                        "status": domain.status, "retryable": domain.retryable
                    }, "snapshot": next}));
                }
            }
        }
    }
    let mut entries = fs::read_dir(workspace.path()).await?;
    let mut backups = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"scheduled-prompts.json.v")
        {
            backups.push(fs::read_to_string(entry.path()).await?);
        }
    }
    let disk = match fs::read_to_string(&store.file_path).await {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    Ok(json!({"initial": initial, "steps": steps, "backups": backups, "disk": disk}))
}

#[test]
fn matches_the_original_store_scripts() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/scheduled-prompt-store");
    let stats = replay(directory, |function, args| {
        if function != "runStoreScript" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), run_store_script(&input))
                    .await
                    .unwrap()
            })
            .map_err(|error| {
                let error: Box<dyn std::error::Error> = error.into();
                let metadata = garcon_interface::diagnostics::error_metadata(error.as_ref());
                CaseError::new(metadata.name, error.to_string())
            })
    });
    assert_eq!(stats.passed, stats.total);
}

fn prompt(id: &str, run_at: &str) -> ScheduledPrompt {
    scheduled_prompt(id, json!({"type": "once", "nextRunAt": run_at}))
}

fn recurring(id: &str, run_at: &str, interval_minutes: i64) -> ScheduledPrompt {
    scheduled_prompt(
        id,
        json!({"type": "recurring", "nextRunAt": run_at, "intervalMinutes": interval_minutes, "endAt": null}),
    )
}

fn scheduled_prompt(id: &str, schedule: Value) -> ScheduledPrompt {
    normalize_scheduled_prompt(&json!({
        "id": id,
        "enabled": true,
        "schedule": schedule,
        "target": {"type": "new-chat", "agentId": "codex", "projectPath": "/synthetic",
            "model": "model", "apiProviderId": id, "modelEndpointId": null, "modelProtocol": null,
            "permissionMode": "default", "thinkingMode": "none", "agentSettingsById": {},
            "preambleChoice": {"mode": "defaults"}},
        "prompt": "Synthetic prompt",
        "createdAt": FIRST,
        "updatedAt": FIRST
    }))
    .unwrap()
}

#[tokio::test]
async fn a_stored_lone_surrogate_escape_disables_its_entry_across_a_save_and_reload() {
    let workspace = tempfile::tempdir().unwrap();
    let writer = store(&workspace);
    writer.init().await.unwrap();
    writer.create(prompt("healthy", SECOND), 0).await.unwrap();
    let healthy = writer.get("healthy").unwrap();
    let mut entry = prompt("surrogate", FIRST);
    entry.prompt = "Shell source".into();
    writer.create(entry, 1).await.unwrap();
    let file = fs::read_to_string(&writer.file_path).await.unwrap();
    let legacy = file.replacen(
        r#""prompt": "Shell source""#,
        r#""prompt": "Shell source \ud800""#,
        1,
    );
    assert_ne!(legacy, file);
    fs::write(&writer.file_path, &legacy).await.unwrap();

    let reopened = store(&workspace);
    reopened.init().await.unwrap();
    assert_eq!(
        fs::read_to_string(&reopened.file_path).await.unwrap(),
        legacy
    );
    let disabled = |store: &ScheduledPromptStore| {
        let entry = store.get("surrogate").unwrap();
        (entry.enabled, entry.prompt)
    };
    assert_eq!(disabled(&reopened), (false, "Shell source \u{fffd}".into()));
    assert_eq!(reopened.get("healthy").unwrap(), healthy);
    assert!(
        reopened
            .claim_occurrence("surrogate", FIRST)
            .await
            .unwrap()
            .is_none()
    );
    let reconciled = reopened
        .reconcile_missed(parse_iso_timestamp(SECOND).unwrap(), false)
        .await
        .unwrap();
    assert!(!reconciled.changed);
    assert_eq!(disabled(&reopened), (false, "Shell source \u{fffd}".into()));

    reopened
        .reorder(
            &["surrogate".to_owned(), "healthy".to_owned()],
            reopened.revision(),
        )
        .await
        .unwrap();
    let saved = fs::read_to_string(&reopened.file_path).await.unwrap();
    assert!(!saved.contains(r"\ud800"), "{saved}");
    let reloaded = store(&workspace);
    reloaded.init().await.unwrap();
    assert_eq!(disabled(&reloaded), (false, "Shell source \u{fffd}".into()));
    assert_eq!(reloaded.get("healthy").unwrap(), healthy);
}

fn raw_entry(id: &str, leading_fields: &str) -> String {
    let mut entry = serde_json::to_value(prompt("raw", FIRST)).unwrap();
    let object = entry.as_object_mut().unwrap();
    object.remove("prompt");
    object.insert("id".into(), json!(id));
    let text = serde_json::to_string(&entry).unwrap();
    format!("{{{leading_fields},{}", &text[1..])
}

async fn write_raw_entries(workspace: &TempDir, entries: &[String]) {
    let prompts = entries.join(",");
    let text = format!(r#"{{"version":{FILE_VERSION},"revision":1,"prompts":[{prompts}]}}"#);
    fs::write(workspace.path().join(FILE_NAME), text)
        .await
        .unwrap();
}

#[tokio::test]
async fn disables_exactly_the_entries_whose_loaded_prompt_held_a_lone_surrogate() {
    let workspace = tempfile::tempdir().unwrap();
    write_raw_entries(
        &workspace,
        &[
            raw_entry(" untrimmed ", r#""prompt":"A \ud800""#),
            raw_entry("earlier-key", r#""prompt":"B \ud800","prompt":"B""#),
            raw_entry("later-key", r#""prompt":"C","prompt":"C \udc00""#),
            raw_entry("unknown-key", r#""x\udc00":"y\ud800","prompt":"D""#),
            raw_entry(
                "literal",
                "\"prompt\":\"G \\ufffd \\uffff \u{fffd} \u{ffff}\"",
            ),
            raw_entry(
                "literal-altered",
                "\"prompt\":\"H \\ufffd \\uffff \u{fffd} \u{ffff} \\ud800\"",
            ),
            raw_entry("duplicate", r#""prompt":"E""#),
            raw_entry("duplicate", r#""prompt":"F \ud800""#),
        ],
    )
    .await;
    let store = store(&workspace);
    store.init().await.unwrap();
    let loaded = store
        .list()
        .into_iter()
        .map(|entry| (entry.id, entry.enabled, entry.prompt))
        .collect::<Vec<_>>();
    let expected = [
        ("untrimmed", false, "A \u{fffd}"),
        ("earlier-key", true, "B"),
        ("later-key", false, "C \u{fffd}"),
        ("unknown-key", true, "D"),
        ("literal", true, "G \u{fffd} \u{ffff} \u{fffd} \u{ffff}"),
        (
            "literal-altered",
            false,
            "H \u{fffd} \u{ffff} \u{fffd} \u{ffff} \u{fffd}",
        ),
        ("duplicate", true, "E"),
    ]
    .map(|(id, enabled, prompt)| (id.to_owned(), enabled, prompt.to_owned()));
    assert_eq!(loaded, expected);
}

#[tokio::test]
async fn warns_once_naming_each_prompt_it_disables() {
    const WORKSPACE: &str = "GARCON_SCHEDULED_PROMPT_DISABLE_WARNING_TEST_WORKSPACE";
    if let Ok(workspace) = std::env::var(WORKSPACE) {
        let store = ScheduledPromptStore::new(
            &workspace,
            Default::default(),
            Rc::new(ManualClock::new(CLAIM_TIME)),
        );
        store.init().await.unwrap();
        let enabled = |id| store.get(id).unwrap().enabled;
        assert!(!enabled("altered"));
        assert!(!enabled("invalid-bytes"));
        assert!(enabled("healthy"));
        assert_eq!(store.get("invalid-bytes").unwrap().prompt, "B \u{fffd}");
        assert_eq!(store.get("healthy").unwrap().prompt, "C \u{fffd}");
        assert!(
            store
                .claim_occurrence("invalid-bytes", FIRST)
                .await
                .unwrap()
                .is_none()
        );
        assert!(store.get("invalid-bytes").is_some());
        return;
    }

    let module = module_path!().split_once("::").unwrap().1;
    let case = format!("{module}::warns_once_naming_each_prompt_it_disables");
    let workspace = tempfile::tempdir().unwrap();
    write_raw_entries(
        &workspace,
        &[
            raw_entry("altered", r#""prompt":"A \ud800""#),
            raw_entry("invalid-bytes", r#""prompt":"B ~""#),
            raw_entry("healthy", r#""unknown~key":true,"prompt":"C \ufffd""#),
        ],
    )
    .await;
    let file_path = workspace.path().join(FILE_NAME);
    let mut source = fs::read(&file_path).await.unwrap();
    for byte in &mut source {
        if *byte == b'~' {
            *byte = 0xff;
        }
    }
    fs::write(&file_path, &source).await.unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", &case, "--nocapture"])
        .env(WORKSPACE, workspace.path())
        .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
    let output = run_child_test(child).await;
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{stderr}\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let warnings = stderr
        .lines()
        .filter(|line| line.contains("Disabled scheduled prompt"))
        .collect::<Vec<_>>();
    assert_eq!(
        warnings,
        [
            "[scheduled-prompts] Disabled scheduled prompt altered: malformed Unicode in its stored prompt would be replaced with U+FFFD. Edit the prompt and enable it again.",
            "[scheduled-prompts] Disabled scheduled prompt invalid-bytes: malformed Unicode in its stored prompt would be replaced with U+FFFD. Edit the prompt and enable it again.",
        ]
    );
    assert_eq!(fs::read(&file_path).await.unwrap(), source);
}

#[tokio::test]
async fn warns_once_for_ignored_prompt_records_and_reports_the_backup() {
    const WORKSPACE: &str = "GARCON_SCHEDULED_PROMPT_WARNING_TEST_WORKSPACE";
    const KEPT: &str = "synthetic-kept";
    if let Ok(workspace) = std::env::var(WORKSPACE) {
        let store = ScheduledPromptStore::new(
            &workspace,
            Default::default(),
            Rc::new(ManualClock::new(CLAIM_TIME)),
        );
        store.init().await.unwrap();
        assert_eq!(store.revision(), 7);
        assert_eq!(store.list(), [prompt(KEPT, FIRST)]);
        return;
    }

    let module = module_path!().split_once("::").unwrap().1;
    let case = format!("{module}::warns_once_for_ignored_prompt_records_and_reports_the_backup");
    let kept = serde_json::to_value(prompt(KEPT, FIRST)).unwrap();
    for count in 0..=2 {
        let workspace = tempfile::tempdir().unwrap();
        let invalid_or_duplicate = [Value::Null, kept.clone()];
        let prompts = std::iter::once(kept.clone())
            .chain(invalid_or_duplicate.into_iter().take(count))
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&json!({
            "version": FILE_VERSION, "revision": 7, "prompts": prompts,
        }))
        .unwrap();
        fs::write(workspace.path().join("scheduled-prompts.json"), &bytes)
            .await
            .unwrap();

        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", &case, "--nocapture"])
            .env(WORKSPACE, workspace.path())
            .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
        let output = run_child_test(child).await;
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            output.status.success(),
            "{stderr}\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let warnings = stderr
            .lines()
            .filter(|line| line.contains("invalid or duplicate scheduled prompt record"))
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), usize::from(count != 0), "{stderr}");
        if count != 0 {
            let suffix = if count == 1 { "" } else { "s" };
            let text = format!(
                "[scheduled-prompts] Ignored {count} invalid or duplicate scheduled prompt record{suffix} while loading scheduled-prompts.json. Original file backed up to "
            );
            let logged_path = warnings[0]
                .strip_prefix(&text)
                .and_then(|path| path.strip_suffix('.'))
                .unwrap();
            let backup =
                find_existing_backup(&workspace.path().join(FILE_NAME), &bytes, FILE_VERSION)
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(logged_path, backup.display().to_string());
            assert_eq!(fs::read(backup).await.unwrap(), bytes);
        }
    }
}

#[tokio::test]
async fn both_implementations_read_each_others_writes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let workspace = tempfile::tempdir().unwrap();
        let store = store(&workspace);
        store.init().await.unwrap();
        store.create(prompt("a", FIRST), 0).await.unwrap();
        store.create(prompt("b", SECOND), 1).await.unwrap();
        assert_eq!(snapshot(&store).to_string(), r#"{"revision":2,"prompts":[{"id":"a","enabled":true,"schedule":{"type":"once","nextRunAt":"2030-01-01T23:59:00.000Z"},"target":{"type":"new-chat","agentId":"codex","projectPath":"/synthetic","model":"model","apiProviderId":"a","modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},"prompt":"Synthetic prompt","createdAt":"2030-01-01T23:59:00.000Z","updatedAt":"2030-01-01T23:59:00.000Z"},{"id":"b","enabled":true,"schedule":{"type":"once","nextRunAt":"2030-01-02T00:00:00.000Z"},"target":{"type":"new-chat","agentId":"codex","projectPath":"/synthetic","model":"model","apiProviderId":"b","modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},"prompt":"Synthetic prompt","createdAt":"2030-01-01T23:59:00.000Z","updatedAt":"2030-01-01T23:59:00.000Z"}]}"#);
        store.reorder(&["b".into(), "a".into()], 2).await.unwrap();
        assert_eq!(fs::read_to_string(&store.file_path).await.unwrap(), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/scheduled-prompts-v3.json")));
        store.init().await.unwrap();
        assert_eq!(snapshot(&store).to_string(), r#"{"revision":3,"prompts":[{"id":"b","enabled":true,"schedule":{"type":"once","nextRunAt":"2030-01-02T00:00:00.000Z"},"target":{"type":"new-chat","agentId":"codex","projectPath":"/synthetic","model":"model","apiProviderId":"b","modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},"prompt":"Synthetic prompt","createdAt":"2030-01-01T23:59:00.000Z","updatedAt":"2030-01-01T23:59:00.000Z"},{"id":"a","enabled":true,"schedule":{"type":"once","nextRunAt":"2030-01-01T23:59:00.000Z"},"target":{"type":"new-chat","agentId":"codex","projectPath":"/synthetic","model":"model","apiProviderId":"a","modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},"prompt":"Synthetic prompt","createdAt":"2030-01-01T23:59:00.000Z","updatedAt":"2030-01-01T23:59:00.000Z"}]}"#);
        assert_eq!(store.revision(), 3);
        assert_eq!(
            store
                .list()
                .iter()
                .map(|prompt| prompt.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&store.file_path)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    })
    .await
    .unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_backup_write_leaves_the_original_and_no_partial_backup() {
    use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};

    const SOURCE: &[u8] = b"{ \"version\": 3, \"prompts\": [] }\n";
    if let Some(dir) = file_size_limited_test_dir() {
        let store = ScheduledPromptStore::new(
            dir.to_str().unwrap(),
            Default::default(),
            Rc::new(ManualClock::new(CLAIM_TIME)),
        );
        let result = backup_file(&store.file_path, SOURCE, 3, CLAIM_TIME, Uuid::nil())
            .await
            .map_err(Box::<dyn std::error::Error>::from);
        assert!(
            matches!(&result, Err(error) if error.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::FileTooLarge)),
            "expected the backup write error, got {result:?}"
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(store.init().await.is_err());
        assert_eq!(fs::read(&store.file_path).await.unwrap(), SOURCE);
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    fs::write(&store.file_path, SOURCE).await.unwrap();
    run_file_size_limited_test(
        "scheduled_prompts::store::tests::failed_backup_write_leaves_the_original_and_no_partial_backup",
        dir.path(),
    )
    .await;
    store.init().await.unwrap();
    let backup = find_existing_backup(&store.file_path, SOURCE, 3)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(backup).await.unwrap(), SOURCE);
}

#[tokio::test]
async fn failed_migration_leaves_its_original_and_reuses_the_private_backup() {
    let workspace = tempfile::tempdir().unwrap();
    let mut store = store(&workspace);
    let source = b"{ \"version\": 3, \"prompts\": [] }\n";
    fs::write(&store.file_path, source).await.unwrap();
    let fixed_uuid = Uuid::nil();
    let temporary_path = workspace.path().join(format!(
        ".scheduled-prompts.json.{}.{fixed_uuid}.tmp",
        std::process::id()
    ));
    fs::create_dir(&temporary_path).await.unwrap();
    store.writer = Rc::new(JsonFileStore::new(SystemClock, move || fixed_uuid));
    assert!(
        !store
            .init()
            .await
            .map_err(Box::<dyn std::error::Error>::from)
            .unwrap_err()
            .downcast_ref::<ScheduledPromptWriteError>()
            .unwrap()
            .renamed
    );
    assert_eq!(fs::read(&store.file_path).await.unwrap(), source);
    let backup = find_existing_backup(&store.file_path, source, 3)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(&backup).await.unwrap(), source);
    fs::remove_dir(temporary_path).await.unwrap();
    store.init().await.unwrap();
    assert_eq!(
        find_existing_backup(&store.file_path, source, 3)
            .await
            .unwrap(),
        Some(backup)
    );
    assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn exclusive_backup_collision_does_not_delete_an_existing_file() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    let backup = store
        .file_path
        .with_file_name("scheduled-prompts.json.v1-backup-20300101T120000000Z-00000000");
    fs::write(&backup, b"Existing backup").await.unwrap();
    let error: Box<dyn std::error::Error> = backup_file(
        &store.file_path,
        b"Synthetic source",
        1,
        CLAIM_TIME,
        Uuid::nil(),
    )
    .await
    .unwrap_err()
    .into();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&backup).await.unwrap(), b"Existing backup");
}

async fn create_private_backup(path: &Path, source: &[u8]) {
    let mut backup = private_file::async_file_options()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .unwrap();
    backup.write_all(source).await.unwrap();
    backup.flush().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn backup_lookup_keeps_native_names_and_prefers_the_newest_matching_backup() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join(OsStr::from_bytes(b"state-\xff.json"));
    let other = workspace.path().join(OsStr::from_bytes(b"state-\xfe.json"));
    let alias = workspace.path().join("state-\u{fffd}.json");
    let source = b"synthetic source";
    for (path, time) in [(&other, CLAIM_TIME + 1), (&alias, CLAIM_TIME + 2)] {
        backup_file(path, source, 3, time, Uuid::nil())
            .await
            .unwrap();
    }
    assert_eq!(find_existing_backup(&path, source, 3).await.unwrap(), None);

    let invalid_suffix = workspace
        .path()
        .join(OsStr::from_bytes(b"state-\xff.json.v3-backup-\xff"));
    create_private_backup(&invalid_suffix, source).await;
    assert_eq!(mode(&invalid_suffix).await, 0o600);
    assert_eq!(find_existing_backup(&path, source, 3).await.unwrap(), None);

    let older = backup_file(&path, b"different source", 3, CLAIM_TIME - 1, Uuid::nil())
        .await
        .unwrap();
    let newest = backup_file(&path, source, 3, CLAIM_TIME, Uuid::nil())
        .await
        .unwrap();
    fs::write(older, source).await.unwrap();
    assert_eq!(
        find_existing_backup(&path, source, 3).await.unwrap(),
        Some(newest)
    );
}

#[tokio::test]
async fn backup_lookup_prefers_utf16_order_over_utf8_byte_order() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    let bmp = store
        .file_path
        .with_file_name("scheduled-prompts.json.v3-backup-\u{e000}");
    let supplementary = store
        .file_path
        .with_file_name("scheduled-prompts.json.v3-backup-\u{10000}");
    let source = b"synthetic source";
    for path in [&bmp, &supplementary] {
        create_private_backup(path, source).await;
    }
    assert_eq!(
        find_existing_backup(&store.file_path, source, 3)
            .await
            .unwrap()
            .as_deref(),
        Some(bmp.as_path())
    );
    fs::remove_file(bmp).await.unwrap();
    assert_eq!(
        find_existing_backup(&store.file_path, source, 3)
            .await
            .unwrap(),
        Some(supplementary)
    );
}

#[cfg(windows)]
#[tokio::test]
async fn backup_lookup_does_not_confuse_an_unpaired_surrogate_basename_with_its_lossy_alias() {
    use std::os::windows::ffi::OsStringExt;

    let workspace = tempfile::tempdir().unwrap();
    let mut native_name = OsString::from("state-");
    native_name.push(OsString::from_wide(&[0xd800]));
    native_name.push(".json");
    let alias = "state-\u{fffd}.json";
    assert!(native_name.to_str().is_none());
    assert_eq!(native_name.to_string_lossy(), alias);
    let path = workspace.path().join(native_name);
    let alias_path = workspace.path().join(alias);
    let backup = alias_path.with_file_name("state-\u{fffd}.json.v3-backup-\u{fffd}");
    let source = b"synthetic source";
    fs::write(&backup, source).await.unwrap();
    assert_eq!(
        find_existing_backup(&alias_path, source, 3).await.unwrap(),
        Some(backup)
    );
    assert_eq!(find_existing_backup(&path, source, 3).await.unwrap(), None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn migration_reuses_a_backup_under_a_non_utf8_parent() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join(OsStr::from_bytes(b"workspace-\xff"));
    fs::create_dir(&workspace).await.unwrap();
    let store = ScheduledPromptStore::new(
        &workspace,
        Default::default(),
        Rc::new(ManualClock::new(CLAIM_TIME)),
    );
    let source = b"{ \"version\": 3, \"prompts\": [] }\n";
    fs::write(&store.file_path, source).await.unwrap();
    let backup = backup_file(&store.file_path, source, 3, CLAIM_TIME, Uuid::nil())
        .await
        .unwrap();

    store.init().await.unwrap();
    assert_eq!(read_json(&store.file_path).await["version"], FILE_VERSION);
    assert_eq!(fs::read(&backup).await.unwrap(), source);
    assert_eq!(std::fs::read_dir(workspace).unwrap().count(), 2);
}

struct UnconfirmedWrite;

#[async_trait::async_trait(?Send)]
impl ScheduledPromptWriter for UnconfirmedWrite {
    async fn write(
        &self,
        path: &std::path::Path,
        file: &ScheduledPromptsFile,
    ) -> std::result::Result<(), ScheduledPromptWriteError> {
        JsonFileStore::default().write(path, file).await?;
        Err(ScheduledPromptWriteError {
            renamed: true,
            cause: io::Error::other("Directory sync failed").into(),
        })
    }
}

#[tokio::test]
async fn uncertain_write_fences_all_mutations_and_retains_both_provider_references() {
    for operation in ["create", "replace", "remove", "claim", "reorder"] {
        let workspace = tempfile::tempdir().unwrap();
        let mut current = store(&workspace);
        current.init().await.unwrap();
        let first = prompt("a", FIRST);
        let second = prompt("b", SECOND);
        current.create(first.clone(), 0).await.unwrap();
        current.create(second.clone(), 1).await.unwrap();
        current.writer = Rc::new(UnconfirmedWrite);
        let mut candidate = first.clone();
        let outcome = match operation {
            "create" => current.create(prompt("c", FIRST), 2).await,
            "replace" => {
                let ScheduledPromptTarget::NewChat(target) = &mut candidate.target else {
                    unreachable!()
                };
                target.api_provider_id = Some("c".into());
                current.replace(candidate, 2).await.map(|_| ())
            }
            "remove" => current.remove("a", 2).await.map(|_| ()),
            "claim" => current.claim_occurrence("a", FIRST).await.map(|_| ()),
            "reorder" => current.reorder(&["b".into(), "a".into()], 2).await,
            _ => unreachable!(),
        };
        assert!(
            outcome
                .map_err(Box::<dyn std::error::Error>::from)
                .unwrap_err()
                .downcast_ref::<ScheduledPromptWriteError>()
                .unwrap()
                .renamed
        );
        assert_eq!(current.revision(), 2);
        assert_eq!(current.list(), [first.clone(), second.clone()]);
        assert!(current.references_api_provider("a"));
        assert!(current.references_api_provider("b"));
        assert_eq!(
            current.references_api_provider("c"),
            matches!(operation, "create" | "replace")
        );
        let disk = fs::read(&current.file_path).await.unwrap();
        let failures = [
            current.create(prompt("d", FIRST), 2).await,
            current.replace(first.clone(), 2).await.map(|_| ()),
            current.remove("a", 2).await.map(|_| ()),
            current.claim_occurrence("a", FIRST).await.map(|_| ()),
            current.restore(first.clone()).await,
            current.reorder(&["b".into(), "a".into()], 2).await,
            current
                .reconcile_missed(CLAIM_TIME, false)
                .await
                .map(|_| ()),
        ];
        for error in failures
            .into_iter()
            .map(|result| Box::<dyn std::error::Error>::from(result.unwrap_err()))
        {
            let domain = error.downcast_ref::<ScheduledPromptDomainError>().unwrap();
            assert_eq!(
                (domain.code.as_str(), domain.status),
                ("SCHEDULED_PROMPT_STORAGE_UNAVAILABLE", 503)
            );
        }
        assert_eq!(fs::read(&current.file_path).await.unwrap(), disk);
        let restarted = store(&workspace);
        restarted.init().await.unwrap();
        assert_eq!(restarted.revision(), 3);
        restarted.create(prompt("d", FIRST), 3).await.unwrap();
    }
}

fn domain<'a>(error: &'a (dyn Error + 'static)) -> &'a ScheduledPromptDomainError {
    error.downcast_ref::<ScheduledPromptDomainError>().unwrap()
}

fn ids(store: &ScheduledPromptStore) -> Vec<String> {
    store.list().into_iter().map(|prompt| prompt.id).collect()
}

fn messages(result: &ReconciliationResult) -> Vec<&str> {
    result
        .events
        .iter()
        .map(|event| event.message.as_str())
        .collect()
}

async fn read_json(path: impl AsRef<std::path::Path>) -> Value {
    garcon_js::json::from_slice(&fs::read(path).await.unwrap()).unwrap()
}

#[cfg(unix)]
async fn mode(path: impl AsRef<std::path::Path>) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).await.unwrap().permissions().mode() & 0o777
}

async fn assert_stored_consent_refused(workspace: &TempDir, case: &str, json: &Value) {
    let row = normalize_scheduled_prompt(&json["prompts"][0]).expect(case);
    let reopened = store(workspace);
    let bytes = serde_json::to_vec_pretty(json).unwrap();
    fs::write(&reopened.file_path, &bytes).await.unwrap();
    assert_eq!(
        reopened.init().await.expect_err(case).to_string(),
        "Invalid stored workflow schedule consent.",
        "{case}"
    );
    assert!(reopened.list().is_empty(), "{case}");
    let claim = reopened
        .claim_occurrence(&row.id, next_run_at(&row.schedule))
        .await
        .unwrap();
    assert!(claim.is_none(), "{case}");
    assert_eq!(
        fs::read(&reopened.file_path).await.unwrap(),
        bytes,
        "{case}"
    );
}

#[tokio::test]
async fn rejects_mismatched_persisted_published_workflow_consent_without_claiming() {
    const ID: &str = "workflow-schedule";
    let workspace = tempfile::tempdir().unwrap();
    let saved = store(&workspace);
    saved.init().await.unwrap();
    let config: WorkflowScheduleConfig = serde_json::from_value(json!({
        "definitionId": "synthetic-definition",
        "revision": 2,
        "target": {"executorId": "local", "agentId": "shell", "projectPath": "/synthetic"},
        "inputs": {"text": "approved"},
        "budget": {"maxLaunches": 1},
        "schedule": {"type": "recurring", "firstRunAtUtc": FIRST, "intervalMinutes": 60, "endAtUtc": null},
        "maxFirings": 2,
    }))
    .unwrap();
    let published = ScheduledPrompt {
        target: ScheduledPromptTarget::PublishedWorkflow(Box::new(
            PublishedWorkflowScheduledPromptTarget {
                definition_id: config.definition_id.clone(),
                revision: config.revision,
                target: config.target.clone(),
                inputs: config.inputs.clone(),
                budget: config.budget.clone(),
                remaining_firings: config.max_firings,
            },
        )),
        ..recurring(ID, FIRST, 60)
    };
    let plan_digest = "synthetic-plan";
    let grant = WorkflowScheduleGrant {
        config_digest: WorkflowScheduleGrant::digest(&config, plan_digest),
        plan_digest: plan_digest.into(),
        actor: "browser:local".into(),
        username: None,
        credential_revision: None,
        executors: [config.target.executor_id.clone()].into_iter().collect(),
        providers: Default::default(),
        pending_slot: None,
        config,
    };
    saved
        .create_workflow(published.clone(), 0, grant.clone(), || Ok(()))
        .await
        .unwrap();
    let unclaimed = read_json(&saved.file_path).await;
    let control = store(&workspace);
    control.init().await.unwrap();
    assert_eq!(control.get(ID), Some(published));
    assert_eq!(control.workflow_grant(ID), Some(grant));
    let claim = control.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    let pending = read_json(&control.file_path).await;
    let reopened = store(&workspace);
    reopened.init().await.unwrap();
    assert_eq!(reopened.workflow_grant(ID), claim.workflow_grant);
    assert!(reopened.has_pending_workflow_start(ID));
    assert_eq!(reopened.get(ID), claim.next_scheduled_prompt);

    let now = parse_iso_timestamp(SECOND).unwrap();
    assert!(!reopened.reconcile_missed(now, false).await.unwrap().changed);
    let disabled = reopened.reconcile_missed(now, true).await.unwrap();
    assert!(disabled.changed);
    assert!(disabled.events.is_empty());
    assert!(!reopened.get(ID).unwrap().enabled);
    assert!(reopened.has_pending_workflow_start(ID));
    assert!(!reopened.reconcile_missed(now, true).await.unwrap().changed);

    let mut unreadable = unclaimed.clone();
    unreadable["workflowGrants"][ID] = json!({"scriptPermissions":{"mode":"custom","rules":{}}});
    let ordinary = prompt("ordinary", SECOND);
    unreadable["prompts"]
        .as_array_mut()
        .unwrap()
        .push(json!(ordinary));
    fs::write(&saved.file_path, serde_json::to_vec(&unreadable).unwrap())
        .await
        .unwrap();
    let recovered = store(&workspace);
    recovered.init().await.unwrap();
    assert_eq!(recovered.get("ordinary"), Some(ordinary));
    assert!(recovered.get(ID).is_none());
    assert!(recovered.workflow_grant(ID).is_none());
    let cleaned = fs::read(&saved.file_path).await.unwrap();
    store(&workspace).init().await.unwrap();
    assert_eq!(fs::read(&saved.file_path).await.unwrap(), cleaned);

    let mut missing = unclaimed.clone();
    missing.as_object_mut().unwrap().remove("workflowGrants");
    assert_stored_consent_refused(&workspace, "missing published grant", &missing).await;
    for (case, original, path, value) in [
        (
            "changed inputs",
            &unclaimed,
            "/prompts/0/target/inputs/text",
            json!("changed"),
        ),
        (
            "extra firing",
            &unclaimed,
            "/prompts/0/target/remainingFirings",
            json!(3),
        ),
        (
            "off-cadence pending slot",
            &pending,
            "/workflowGrants/workflow-schedule/pendingSlot",
            json!(SECOND),
        ),
        (
            "pending slot without spent allowance",
            &pending,
            "/prompts/0/target/remainingFirings",
            json!(2),
        ),
    ] {
        let mut mismatched = original.clone();
        *mismatched.pointer_mut(path).unwrap() = value;
        assert_stored_consent_refused(&workspace, case, &mismatched).await;
    }
    let mut premature = pending;
    premature["prompts"][0]["schedule"]["nextRunAt"] = json!(FIRST);
    premature["workflowGrants"][ID]["pendingSlot"] = json!("2030-01-01T22:59:00.000Z");
    assert_stored_consent_refused(
        &workspace,
        "pending slot before the approved first slot",
        &premature,
    )
    .await;
}

fn workflow_chat_prompt(id: &str) -> (ScheduledPrompt, WorkflowPromptGrant) {
    let grant = WorkflowPromptGrant {
        run_id: "synthetic-run".into(),
        operation_id: "synthetic-operation".into(),
        attempt: 1,
        approved_by: "browser:local".into(),
        chat_id: "123".into(),
        view_id: "synthetic-view".into(),
        ownership_epoch: "synthetic-epoch".into(),
        executor_id: "local".into(),
        permission_mode: PermissionMode::Default,
        script_permissions: ScriptPermissions::default(),
        policy_revision: "synthetic-policy".into(),
        api_provider_id: None,
    };
    let chat_prompt = ScheduledPrompt {
        target: ScheduledPromptTarget::ExistingChat(ExistingChatScheduledPromptTarget {
            chat_id: grant.chat_id.clone(),
            busy_behavior: ScheduledPromptBusyBehavior::Skip,
            expected_selection: None,
        }),
        ..prompt(id, FIRST)
    };
    (chat_prompt, grant)
}

#[test]
fn chat_positions_preserve_store_order_and_include_disabled_schedules() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    let (mut other, _) = workflow_chat_prompt("other");
    let ScheduledPromptTarget::ExistingChat(target) = &mut other.target else {
        unreachable!()
    };
    target.chat_id = "456".into();
    let (mut disabled, _) = workflow_chat_prompt("a");
    disabled.enabled = false;
    store.file.borrow_mut().prompts = vec![
        workflow_chat_prompt("z").0,
        prompt("new", FIRST),
        other,
        disabled,
    ];
    assert_eq!(store.positions_for_chat("123", None), [0, 3]);
    assert_eq!(store.positions_for_chat("456", None), [2]);
    assert!(store.positions_for_chat("123", Some("other")).is_empty());
    assert_eq!(store.positions_for_chat("123", Some("a")), [3]);
    let revision = store.revision();
    assert_eq!(store.project_at(revision, 3, |p| p.enabled), Some(false));
    store.file.borrow_mut().revision += 1;
    assert_eq!(store.project_at(revision, 3, |p| p.enabled), None);
}

#[tokio::test]
async fn checked_reconciliation_admits_once_even_when_the_current_minute_is_excluded() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    store.init().await.unwrap();
    store.create(prompt("current", SECOND), 0).await.unwrap();
    let now = parse_iso_timestamp(SECOND).unwrap() + 123;
    let admissions = Cell::new(0);
    let admit = || {
        admissions.set(admissions.get() + 1);
        Ok(())
    };
    let unchanged = store
        .reconcile_missed_checked(now, false, admit)
        .await
        .unwrap();
    assert!(!unchanged.changed);
    assert!(unchanged.events.is_empty());
    assert_eq!(admissions.get(), 1);
    assert_eq!(store.revision(), 1);
    assert!(
        store
            .reconcile_missed_checked(now, false, || Err(workflow_consent_error().into()))
            .await
            .is_err()
    );
    let changed = store
        .reconcile_missed_checked(now, true, admit)
        .await
        .unwrap();
    assert!(changed.changed);
    assert_eq!(changed.events.len(), 1);
    assert_eq!(admissions.get(), 2);
    assert_eq!(store.revision(), 2);
    assert!(store.get("current").is_none());
    store.durability_unknown.set(true);
    assert!(
        store
            .reconcile_missed_checked(now, true, admit)
            .await
            .is_err()
    );
    assert_eq!(admissions.get(), 2);
}

#[tokio::test]
async fn rejects_mismatched_persisted_workflow_prompt_consent_without_claiming_as_ordinary() {
    const ID: &str = "workflow-prompt";
    let workspace = tempfile::tempdir().unwrap();
    let saved = store(&workspace);
    saved.init().await.unwrap();
    let (chat_prompt, grant) = workflow_chat_prompt(ID);
    saved
        .create_workflow_prompt(chat_prompt.clone(), 0, grant.clone(), || Ok(()))
        .await
        .unwrap();
    let valid = read_json(&saved.file_path).await;
    let control = store(&workspace);
    control.init().await.unwrap();
    assert_eq!(control.get(ID), Some(chat_prompt));
    let claim = control.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    assert_eq!(claim.workflow_prompt, Some(grant));

    for (case, path, value) in [
        ("changed chat", "/prompts/0/target/chatId", json!("456")),
        (
            "manual bypass",
            "/workflowPrompts/workflow-prompt/permissionMode",
            json!("manualBypass"),
        ),
        (
            "provider bypass",
            "/workflowPrompts/workflow-prompt/permissionMode",
            json!("bypassPermissions"),
        ),
        (
            "missing policy revision",
            "/workflowPrompts/workflow-prompt/policyRevision",
            json!(""),
        ),
    ] {
        let mut mismatched = valid.clone();
        *mismatched.pointer_mut(path).unwrap() = value;
        assert_stored_consent_refused(&workspace, case, &mismatched).await;
    }
}

#[tokio::test]
async fn persisted_workflow_prompt_marker_requires_consent_and_stays_private() {
    const ID: &str = "workflow-prompt";
    let workspace = tempfile::tempdir().unwrap();
    let saved = store(&workspace);
    saved.init().await.unwrap();
    let (workflow, grant) = workflow_chat_prompt(ID);
    let ordinary = ScheduledPrompt {
        id: "ordinary-prompt".into(),
        ..workflow.clone()
    };
    saved
        .create_workflow_prompt(workflow.clone(), 0, grant.clone(), || Ok(()))
        .await
        .unwrap();
    saved.create(ordinary.clone(), 1).await.unwrap();

    let marked = read_json(&saved.file_path).await;
    let public_workflow = serde_json::to_value(&workflow).unwrap();
    assert!(public_workflow.get("workflowCreated").is_none());
    assert_eq!(marked["prompts"][0]["workflowCreated"], true);
    assert_eq!(
        marked["prompts"][1],
        serde_json::to_value(&ordinary).unwrap()
    );
    assert_eq!(snapshot(&saved)["prompts"][0], public_workflow);
    let control = store(&workspace);
    control.init().await.unwrap();
    assert_eq!(control.get(ID), Some(workflow));
    let claim = control.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    assert_eq!(claim.workflow_prompt, Some(grant.clone()));

    let mut missing = marked.clone();
    missing.as_object_mut().unwrap().remove("workflowPrompts");
    assert_stored_consent_refused(&workspace, "marked row without grant", &missing).await;
    let mut malformed = marked.clone();
    malformed["prompts"][0]["workflowCreated"] = json!(false);
    assert_stored_consent_refused(&workspace, "invalid workflow marker", &malformed).await;
    let mut duplicate = marked.clone();
    let row = duplicate["prompts"][0].clone();
    duplicate["prompts"].as_array_mut().unwrap().push(row);
    assert_stored_consent_refused(&workspace, "duplicate marked row", &duplicate).await;

    let mut legacy = marked;
    legacy["prompts"][0] = public_workflow;
    let legacy = serde_json::to_vec_pretty(&legacy).unwrap();
    let reopened = store(&workspace);
    fs::write(&reopened.file_path, &legacy).await.unwrap();
    reopened.init().await.unwrap();
    assert_eq!(fs::read(&reopened.file_path).await.unwrap(), legacy);
    assert!(reopened.has_workflow_prompt(ID));
    let edited = ScheduledPrompt {
        prompt: "Synthetic ordinary edit".into(),
        ..ordinary
    };
    reopened
        .replace(edited.clone(), reopened.revision())
        .await
        .unwrap();
    let stamped = read_json(&reopened.file_path).await;
    assert_eq!(stamped["prompts"][0]["workflowCreated"], true);
    assert_eq!(
        stamped["prompts"][1],
        serde_json::to_value(&edited).unwrap()
    );
    let reloaded = store(&workspace);
    reloaded.init().await.unwrap();
    let claim = reloaded.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    assert_eq!(claim.workflow_prompt, Some(grant));
}

#[tokio::test]
async fn an_unreadable_prompts_file_fails_to_load_instead_of_starting_empty() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    fs::create_dir(&store.file_path).await.unwrap();
    let error: Box<dyn std::error::Error> = store.init().await.unwrap_err().into();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::IsADirectory
    );
    assert!(store.list().is_empty());
    let mut entries = fs::read_dir(workspace.path()).await.unwrap();
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    assert_eq!(names, [FILE_NAME]);
}

#[cfg(unix)]
#[tokio::test]
async fn persists_ordered_mutations_with_revision_conflicts_and_private_permissions() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    store.init().await.unwrap();
    store.create(prompt("a", FIRST), 0).await.unwrap();
    store.create(prompt("b", SECOND), 1).await.unwrap();
    assert_eq!(mode(&store.file_path).await, 0o600);
    store.reorder(&["b".into(), "a".into()], 2).await.unwrap();

    assert_eq!(store.revision(), 3);
    assert_eq!(ids(&store), ["b", "a"]);
    let error: Box<dyn std::error::Error> = store.remove("a", 2).await.unwrap_err().into();
    let conflict = domain(error.as_ref());
    assert_eq!(
        (conflict.code.as_str(), conflict.status),
        ("SCHEDULED_PROMPT_REVISION_CONFLICT", 409)
    );

    let persisted = read_json(&store.file_path).await;
    assert_eq!(
        persisted["prompts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|prompt| prompt["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
    assert_eq!(mode(&store.file_path).await, 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn writes_a_private_backup_instead_of_reusing_one_that_others_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    let source = b"{ \"version\": 3, \"prompts\": [] }\n";
    let exposed = store
        .file_path
        .with_file_name("scheduled-prompts.json.v3-backup-20300101T120000000Z-ffffffff");
    fs::write(&exposed, source).await.unwrap();
    fs::set_permissions(&exposed, std::fs::Permissions::from_mode(0o644))
        .await
        .unwrap();

    assert_eq!(
        find_existing_backup(&store.file_path, source, 3)
            .await
            .unwrap(),
        None
    );
    let created = backup_file(&store.file_path, source, 3, CLAIM_TIME, Uuid::nil())
        .await
        .unwrap();
    assert_eq!(fs::read(&created).await.unwrap(), source);
    assert_eq!(mode(&created).await, 0o600);
    assert_eq!(fs::read(&exposed).await.unwrap(), source);
    assert_eq!(mode(&exposed).await, 0o644);
}

#[tokio::test]
async fn drops_missed_one_offs_and_advances_recurring_prompts_without_replay() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    store.init().await.unwrap();
    store
        .create(prompt("once", "2030-01-01T08:00:00.000Z"), 0)
        .await
        .unwrap();
    store
        .create(recurring("repeat", "2030-01-01T09:00:00.000Z", 120), 1)
        .await
        .unwrap();

    let result = store
        .reconcile_missed(
            parse_iso_timestamp("2030-01-01T14:30:00.000Z").unwrap(),
            false,
        )
        .await
        .unwrap();

    assert!(result.changed);
    assert_eq!(
        messages(&result),
        [
            "Removed missed one-off prompt scheduled for 2030-01-01T08:00:00.000Z.",
            "Skipped 3 missed occurrences; next run is 2030-01-01T15:00:00.000Z.",
        ]
    );
    assert_eq!(store.get("once"), None);
    let next = store.get("repeat").unwrap();
    assert_eq!(next_run_at(&next.schedule), "2030-01-01T15:00:00.000Z");
}

#[tokio::test]
async fn counts_missed_occurrences_exactly_when_the_downtime_is_a_whole_number_of_intervals() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    store.init().await.unwrap();
    store
        .create(recurring("repeat", "2030-01-01T09:00:00.000Z", 120), 0)
        .await
        .unwrap();

    let result = store
        .reconcile_missed(
            parse_iso_timestamp("2030-01-01T13:00:00.000Z").unwrap(),
            false,
        )
        .await
        .unwrap();

    assert_eq!(
        messages(&result),
        ["Skipped 2 missed occurrences; next run is 2030-01-01T13:00:00.000Z."]
    );
    let next = store.get("repeat").unwrap();
    assert_eq!(next_run_at(&next.schedule), "2030-01-01T13:00:00.000Z");
}

#[tokio::test]
async fn recurring_slot_claim_is_durable_and_is_not_claimed_again_after_restart() {
    let workspace = tempfile::tempdir().unwrap();
    let writer = store(&workspace);
    writer.init().await.unwrap();
    writer
        .create(recurring("repeat", FIRST, 1), 0)
        .await
        .unwrap();
    let claim = writer
        .claim_occurrence("repeat", FIRST)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next_run_at(&claim.scheduled_prompt.schedule), FIRST);
    assert_eq!(
        next_run_at(&claim.next_scheduled_prompt.unwrap().schedule),
        SECOND
    );
    drop(writer);

    let reopened = store(&workspace);
    reopened.init().await.unwrap();
    assert!(
        reopened
            .claim_occurrence("repeat", FIRST)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(reopened.revision(), 2);
    let after = parse_iso_timestamp(SECOND).unwrap() + MINUTE.as_millis() as i64;
    let missed = reopened.reconcile_missed(after, false).await.unwrap();
    assert!(missed.changed);
    assert!(
        reopened
            .claim_occurrence("repeat", SECOND)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        next_run_at(&reopened.get("repeat").unwrap().schedule),
        to_iso_string(after).unwrap()
    );
}

#[tokio::test]
async fn rejects_a_reorder_that_would_drop_a_prompt() {
    for ordered in [
        vec!["a", "c", "foreign"],
        vec!["a", "b", "c", "foreign"],
        vec!["a", "a", "c"],
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let store = store(&workspace);
        store.init().await.unwrap();
        for (revision, id) in ["a", "b", "c"].iter().enumerate() {
            store
                .create(prompt(id, FIRST), revision as u64)
                .await
                .unwrap();
        }

        let ordered: Vec<String> = ordered.into_iter().map(String::from).collect();
        let error: Box<dyn std::error::Error> =
            store.reorder(&ordered, 3).await.unwrap_err().into();
        let invalid = domain(error.as_ref());
        assert_eq!(
            (invalid.code.as_str(), invalid.status),
            ("SCHEDULED_PROMPT_VALIDATION_FAILED", 400)
        );
        assert_eq!(store.revision(), 3);
        assert_eq!(ids(&store), ["a", "b", "c"]);
    }
}

#[tokio::test]
async fn get_returns_only_the_prompt_with_the_requested_id() {
    let workspace = tempfile::tempdir().unwrap();
    let store = store(&workspace);
    store.init().await.unwrap();
    store.create(prompt("a", FIRST), 0).await.unwrap();
    let second = prompt("b", SECOND);
    store.create(second.clone(), 1).await.unwrap();

    assert_eq!(store.get("b"), Some(second));
    assert_eq!(store.get("a").unwrap().id, "a");
    assert_eq!(store.get("missing"), None);
}

#[test]
fn a_scheduled_prompt_error_resolves_to_its_public_refusal_and_no_other_error_does() {
    let mut conflict = ScheduledPromptDomainError::new(
        "SCHEDULED_PROMPT_REVISION_CONFLICT",
        "Synthetic conflict",
        409,
    );
    conflict.retryable = true;
    assert_eq!(
        scheduled_prompt_refusal(&conflict),
        Some(PublicRefusal {
            status: 409,
            code: "SCHEDULED_PROMPT_REVISION_CONFLICT",
            message: "Synthetic conflict",
            retryable: true,
        })
    );
    let unrelated = std::io::Error::other("Synthetic unrelated failure");
    assert_eq!(scheduled_prompt_refusal(&unrelated), None);
}

#[tokio::test]
async fn unreadable_workflow_prompt_grant_drops_only_its_prompt() {
    const ID: &str = "workflow-child";
    let workspace = tempfile::tempdir().unwrap();
    let saved = store(&workspace);
    saved.init().await.unwrap();
    saved.create(prompt("plain", SECOND), 0).await.unwrap();
    let (chat_prompt, grant) = workflow_chat_prompt(ID);
    saved
        .create_workflow_prompt(chat_prompt, 1, grant, || Ok(()))
        .await
        .unwrap();
    let reopened = store(&workspace);
    let mut earlier: Value =
        garcon_js::json::from_slice(&fs::read(&reopened.file_path).await.unwrap()).unwrap();
    earlier["workflowPrompts"][ID]["scriptPermissions"] =
        json!({"mode":"custom","rules":{"send_message":"allow"}});
    fs::write(&reopened.file_path, earlier.to_string())
        .await
        .unwrap();

    reopened.init().await.unwrap();
    let prompts = reopened.list();
    assert_eq!(
        prompts
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["plain"]
    );
    let cleaned = fs::read(&reopened.file_path).await.unwrap();
    assert!(
        read_json(&reopened.file_path)
            .await
            .get("workflowPrompts")
            .is_none()
    );
    store(&workspace).init().await.unwrap();
    assert_eq!(fs::read(&reopened.file_path).await.unwrap(), cleaned);
}
