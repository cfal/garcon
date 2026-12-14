use std::{path::Path, rc::Rc, time::Duration};

use garcon_base::{log::LOG_LEVEL_VARIABLE, panic_containment::test_fault};
use garcon_contract::chat_id::ChatId;
use garcon_ledger::{
    blocks::BLOCK_MAX_ROWS,
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    directories::V4_LEDGER_FILENAME,
    fault_points::{BLOCK_BLOB_READ, OPEN_SUBMITTED},
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKeyError, PinAcquireError,
        TranscriptLedgerStore,
    },
};
use serde_json::json;
use tokio::{task::LocalSet, time::timeout};

use super::observe_registered_ledger;

const CHAT: &str = "1000000000000001";
const UNREADABLE_CHAT: &str = "1000000000000002";
const RETIRED_AT_REGISTRATION_CHAT: &str = "1000000000000003";
const RETIRED_DURING_PROBE_CHAT: &str = "1000000000000004";
const WAIT: Duration = Duration::from_secs(10);
const CHILD_WAIT: Duration = Duration::from_secs(120);
const UNOBSERVED_CHILD_ROOT: &str = "GARCON_LEDGER_BOOTSTRAP_UNOBSERVED_ROOT";
const RETIRED: &str = "Transcript ledger incarnation was retired";

fn store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap())
}

fn chat(id: &str) -> ChatId {
    ChatId::parse_str(id).unwrap()
}

fn sealed(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(error.downcast_ref(), Some(LedgerAdmissionError::Sealed))
}

fn write_unreadable_ledger(root: &Path, chat_id: &str) {
    std::fs::write(
        root.join(chat_id),
        b"synthetic file in place of a ledger directory",
    )
    .unwrap();
}

async fn seed_cold_ledger(store: &Rc<TranscriptLedgerStore>, chat_id: &str) {
    let notice = LedgerRowDraft {
        at: "2030-01-01T12:00:00.000Z".into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic notice".into(),
            detail: LedgerNoticeDetail::Other(json!({}).into()),
        },
    };
    store
        .seed_view_for_test(
            chat_id,
            InitializeViewInput {
                view_id: Some(transcript_view_id("view-bootstrap").unwrap()),
                content_start_ordinal: 1,
                rows: &vec![notice; BLOCK_MAX_ROWS],
            },
        )
        .await
        .unwrap();
    store.close_chat_for_test(chat_id).await.unwrap();
}

async fn observe(store: &Rc<TranscriptLedgerStore>, chat_id: &str) {
    timeout(WAIT, observe_registered_ledger(store, chat(chat_id)))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn startup_observation_retries_a_transient_probe_failure_until_the_ledger_installs() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            seed_cold_ledger(&store, CHAT).await;
            let mut fault = test_fault::fail(
                BLOCK_BLOB_READ,
                &store
                    .ledger_directory_for_test(CHAT)
                    .join(V4_LEDGER_FILENAME),
            );
            observe(&store, CHAT).await;
            timeout(WAIT, fault.entered()).await.unwrap();
            let key = store.capture_chat_key(CHAT).unwrap();
            drop(store.pin_installed(&key).unwrap());
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn startup_observation_gives_up_on_a_failing_probe_after_three_attempts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write_unreadable_ledger(root.path(), UNREADABLE_CHAT);
            let store = store(root.path());
            let submitted = test_fault::count(OPEN_SUBMITTED, root.path());
            observe(&store, UNREADABLE_CHAT).await;
            assert_eq!(submitted.count(), 3);
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn startup_observation_stops_when_the_store_is_sealed_before_registration() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            store.close_for_test().await.unwrap();
            let error = observe_registered_ledger(&store, chat(CHAT))
                .await
                .unwrap_err();
            assert!(sealed(error.as_ref()), "{error}");
        })
        .await;
}

#[tokio::test]
async fn startup_observation_stops_when_the_store_seals_during_its_probe() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            seed_cold_ledger(&store, CHAT).await;
            let mut hold = store.hold_next_cold_open_for_test(CHAT).unwrap();
            let mut observing = Box::pin(observe_registered_ledger(&store, chat(CHAT)));
            tokio::select! {
                result = &mut observing => panic!("observation settled before its cold probe: {result:?}"),
                entered = timeout(WAIT, hold.entered()) => { entered.unwrap().unwrap(); }
            }
            let closing = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.close_for_test().await }
            });
            timeout(WAIT, async {
                while !matches!(
                    store.register_chat_key(CHAT),
                    Err(LedgerKeyError::Admission(LedgerAdmissionError::Sealed))
                ) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            hold.release();
            let error = timeout(WAIT, observing).await.unwrap().unwrap_err();
            assert!(sealed(error.as_ref()), "{error}");
            timeout(WAIT, closing).await.unwrap().unwrap().unwrap();
        })
        .await;
}

async fn observe_a_chat_retired_before_registration(store: &Rc<TranscriptLedgerStore>) {
    let mut rename = store
        .hold_next_trash_rename_for_test(RETIRED_AT_REGISTRATION_CHAT)
        .unwrap();
    let deleting = tokio::task::spawn_local({
        let store = store.clone();
        async move {
            store
                .delete_chat_for_test(RETIRED_AT_REGISTRATION_CHAT)
                .await
        }
    });
    timeout(WAIT, rename.entered()).await.unwrap().unwrap();
    assert!(matches!(
        store.register_chat_key(RETIRED_AT_REGISTRATION_CHAT),
        Err(LedgerKeyError::Admission(LedgerAdmissionError::Retired))
    ));
    observe(store, RETIRED_AT_REGISTRATION_CHAT).await;
    rename.release();
    timeout(WAIT, deleting).await.unwrap().unwrap().unwrap();
}

async fn observe_a_chat_retired_during_its_probe(store: &Rc<TranscriptLedgerStore>) {
    let mut open = store
        .hold_next_cold_open_for_test(RETIRED_DURING_PROBE_CHAT)
        .unwrap();
    let mut observing = Box::pin(observe_registered_ledger(
        store,
        chat(RETIRED_DURING_PROBE_CHAT),
    ));
    tokio::select! {
        result = &mut observing => panic!("observation settled before its cold probe: {result:?}"),
        entered = timeout(WAIT, open.entered()) => { entered.unwrap().unwrap(); }
    }
    let deleting = tokio::task::spawn_local({
        let store = store.clone();
        async move { store.delete_chat_for_test(RETIRED_DURING_PROBE_CHAT).await }
    });
    timeout(WAIT, async {
        while store.capture_chat_key(RETIRED_DURING_PROBE_CHAT).is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    open.release();
    timeout(WAIT, observing).await.unwrap().unwrap();
    timeout(WAIT, deleting).await.unwrap().unwrap().unwrap();
}

async fn observe_unobservable_ledgers(root: &Path) {
    let fenced = root.join(CHAT);
    std::fs::create_dir(&fenced).unwrap();
    std::fs::write(
        fenced.join(V4_LEDGER_FILENAME),
        b"synthetic bytes that are not a database",
    )
    .unwrap();
    write_unreadable_ledger(root, UNREADABLE_CHAT);
    let store = store(root);
    seed_cold_ledger(&store, RETIRED_AT_REGISTRATION_CHAT).await;
    seed_cold_ledger(&store, RETIRED_DURING_PROBE_CHAT).await;
    observe(&store, CHAT).await;
    observe(&store, UNREADABLE_CHAT).await;
    observe_a_chat_retired_before_registration(&store).await;
    observe_a_chat_retired_during_its_probe(&store).await;
    let key = store.capture_chat_key(CHAT).unwrap();
    assert!(matches!(
        store.probe_existing_pinned(&key).await,
        Err(PinAcquireError::Fenced { .. })
    ));
    store.close_for_test().await.unwrap();
}

#[tokio::test]
async fn startup_observation_warns_only_for_ledgers_it_could_not_observe() {
    if let Some(root) = std::env::var_os(UNOBSERVED_CHILD_ROOT) {
        LocalSet::new()
            .run_until(observe_unobservable_ledgers(Path::new(&root)))
            .await;
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let test = concat!(
        module_path!(),
        "::startup_observation_warns_only_for_ledgers_it_could_not_observe"
    )
    .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
    .unwrap();
    let output = timeout(
        CHILD_WAIT,
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(UNOBSERVED_CHILD_ROOT, root.path())
            .env(LOG_LEVEL_VARIABLE, "warn")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let warning =
        |chat: &str| format!("[ledger:bootstrap] Could not observe the ledger for chat {chat}: ");
    let warned = |chat: &str, error: &str| {
        let line = format!("{}{error}", warning(chat));
        stderr.lines().any(|warned| warned == line)
    };
    assert!(stderr.contains(&warning(UNREADABLE_CHAT)), "{stderr}");
    assert!(warned(RETIRED_AT_REGISTRATION_CHAT, RETIRED), "{stderr}");
    assert!(warned(RETIRED_DURING_PROBE_CHAT, RETIRED), "{stderr}");
    assert!(!stderr.contains(&warning(CHAT)), "{stderr}");
}
