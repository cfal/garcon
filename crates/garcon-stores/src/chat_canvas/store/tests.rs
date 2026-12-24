use std::{error::Error, path::Path};

use garcon_base::json_file_store::{WriteFileError, testing::fail_directory_sync};
use garcon_contract::chat_canvas::parse_canvas_content;
use garcon_js::ManualClock;
use serde::Serialize;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

fn wire(value: &impl Serialize) -> Value {
    json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
}

fn content(title: &str) -> CanvasContent {
    parse_canvas_content(&json!({"title":title,"nodes":[],"connections":[]})).unwrap()
}

fn code(error: impl Into<Box<dyn Error>>) -> &'static str {
    let error: Box<dyn Error> = error.into();
    error.downcast_ref::<CanvasError>().unwrap().code
}

#[tokio::test]
async fn bun_and_rust_read_each_others_canvas_files() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("chat-canvases/fixture.json");
                std::fs::create_dir(path.parent().unwrap()).unwrap();
                std::fs::write(&path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/canvas-disk-seed.json"))).unwrap();
                let bun: Value = garcon_js::json::from_str(r#"{"canvas":{"version":1,"id":"fixture","revision":1,"updatedAt":"2026-01-01T00:00:00.000Z","content":{"title":"Original canvas","nodes":[{"id":"box","position":{"x":-1.5,"y":2},"type":"box","title":"Synthetic box"}],"connections":[]}},"list":{"canvases":[{"id":"fixture","title":"Original canvas","revision":1,"updatedAt":"2026-01-01T00:00:00.000Z"}],"unavailableIds":[]}}"#).unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let current = store.get("fixture").await.unwrap();
            assert_eq!(wire(&current), bun["canvas"]);
            assert_eq!(wire(&store.list().await.unwrap()), bun["list"]);
            assert_eq!(
                fs::read_to_string(&path).await.unwrap(),
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/canvas-disk-seed.json"))
            );
            let mut changed = current.content.clone();
            changed.title = "Rust update".into();
            let next = store
                .update("fixture".into(), current.revision, changed)
                .await
                .unwrap();
            assert_eq!(next.revision, current.revision + 1);
            assert_eq!(
                date_parse(&next.updated_at),
                date_parse(&current.updated_at).map(|time| time + 1)
            );
            let reread: Value = garcon_js::json::from_str(r#"{"canvas":{"version":1,"id":"fixture","revision":2,"updatedAt":"2026-01-01T00:00:00.001Z","content":{"title":"Rust update","nodes":[{"id":"box","position":{"x":-1.5,"y":2},"type":"box","title":"Synthetic box"}],"connections":[]}},"list":{"canvases":[{"id":"fixture","title":"Rust update","revision":2,"updatedAt":"2026-01-01T00:00:00.001Z"}],"unavailableIds":[]}}"#).unwrap();
            assert_eq!(wire(&next), reread["canvas"]);
            assert_eq!(wire(&store.list().await.unwrap()), reread["list"]);
            let reopened = CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
                assert_eq!(wire(&reopened.get("fixture").await.unwrap()), reread["canvas"]);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&path).await.unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
        })
        .await;
}

#[tokio::test]
async fn identical_content_retries_win_over_stale_revisions_without_rewriting() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().to_str().unwrap();
            let store = CanvasStore::new(dir, Rc::new(ManualClock::new(0)));
            assert_eq!(store.list().await.unwrap().canvases.len(), 0);
            let first = store
                .create("fixture".into(), content("Canvas"))
                .await
                .unwrap();
            let path = root.path().join("chat-canvases/fixture.json");
            let bytes = fs::read(&path).await.unwrap();
            assert_eq!(
                store
                    .update("fixture".into(), 99, first.content.clone())
                    .await
                    .unwrap(),
                first
            );
            assert_eq!(
                store
                    .create("fixture".into(), first.content.clone())
                    .await
                    .unwrap(),
                first
            );
            assert_eq!(
                code(
                    store
                        .update("fixture".into(), 99, content("Changed"))
                        .await
                        .unwrap_err()
                ),
                "CANVAS_CONFLICT"
            );
            assert_eq!(
                code(
                    store
                        .create("fixture".into(), content("Changed"))
                        .await
                        .unwrap_err()
                ),
                "CANVAS_EXISTS"
            );
            assert_eq!(
                code(store.remove("fixture".into(), 99).await.unwrap_err()),
                "CANVAS_CONFLICT"
            );
            assert_eq!(fs::read(&path).await.unwrap(), bytes);
            store
                .remove("fixture".into(), first.revision)
                .await
                .unwrap();
            assert_eq!(
                code(
                    store
                        .remove("fixture".into(), first.revision)
                        .await
                        .unwrap_err()
                ),
                "CANVAS_NOT_FOUND"
            );
        })
        .await;
}

#[tokio::test]
async fn admits_exactly_one_concurrent_edit_and_preserves_lost_response_retries() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let original = store
                .create("catalog".into(), content("Canvas"))
                .await
                .unwrap();
            assert_eq!(
                store
                    .create("catalog".into(), original.content.clone())
                    .await
                    .unwrap(),
                original
            );
            let (first, second) = tokio::join!(
                store.update("catalog".into(), original.revision, content("First")),
                store.update("catalog".into(), original.revision, content("Second")),
            );
            let (accepted, conflict) = match (first, second) {
                (Ok(canvas), Err(error)) | (Err(error), Ok(canvas)) => (canvas, error),
                _ => panic!("expected exactly one edit to commit"),
            };
            assert_eq!(code(conflict), "CANVAS_CONFLICT");
            assert_eq!(store.get("catalog").await.unwrap(), accepted);
            assert_eq!(
                store
                    .update(
                        "catalog".into(),
                        original.revision,
                        accepted.content.clone()
                    )
                    .await
                    .unwrap(),
                accepted
            );
            store
                .remove("catalog".into(), accepted.revision)
                .await
                .unwrap();
            assert!(store.list().await.unwrap().canvases.is_empty());
        })
        .await;
}

fn open(root: &Path) -> Rc<CanvasStore> {
    CanvasStore::new(root.to_str().unwrap(), Rc::new(ManualClock::new(0)))
}

fn assert_directory_sync_failure(error: impl Into<Box<dyn Error>>) {
    let error: Box<dyn Error> = error.into();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().to_string(),
        "Injected directory sync failure"
    );
}

async fn write_canvas(store: &Rc<CanvasStore>, update: bool) -> Result<ChatCanvas> {
    if update {
        store.update("board".into(), 1, content("Candidate")).await
    } else {
        store.create("board".into(), content("Candidate")).await
    }
}

#[tokio::test]
async fn confirms_directory_durability_before_acknowledging_an_identical_s_retry() {
    LocalSet::new().run_until(async {
        for update in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("chat-canvases");
            let store = open(root.path());
            if update { store.create("board".into(), content("Work")).await.unwrap(); }
            let fault = fail_directory_sync(&directory);
            let failure: Box<dyn std::error::Error> = write_canvas(&store, update).await.unwrap_err().into();
            assert!(matches!(failure.downcast_ref::<WriteFileError>(), Some(WriteFileError::Atomic(error)) if error.renamed));
            let candidate = store.get("board").await.unwrap();
            assert_eq!(candidate.revision, if update { 2 } else { 1 });
            let bytes = fs::read(directory.join("board.json")).await.unwrap();
            assert_directory_sync_failure(write_canvas(&store, update).await.unwrap_err());
            let reopened = open(root.path());
            assert_directory_sync_failure(write_canvas(&reopened, update).await.unwrap_err());
            drop(fault);
            assert_eq!(write_canvas(&reopened, update).await.unwrap(), candidate);
            assert_eq!(fs::read(directory.join("board.json")).await.unwrap(), bytes);
        }
    }).await;
}

#[tokio::test]
async fn confirms_a_prior_unlink_is_durable_before_returning_an_accepted_deletion_404() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            store.create("board".into(), content("Work")).await.unwrap();
            let fault = fail_directory_sync(&root.path().join("chat-canvases"));
            assert_directory_sync_failure(store.remove("board".into(), 1).await.unwrap_err());
            assert_eq!(
                code(store.get("board").await.unwrap_err()),
                "CANVAS_NOT_FOUND"
            );
            assert_directory_sync_failure(store.remove("board".into(), 1).await.unwrap_err());
            let reopened = open(root.path());
            assert_directory_sync_failure(reopened.remove("board".into(), 1).await.unwrap_err());
            drop(fault);
            let failure: Box<dyn std::error::Error> =
                reopened.remove("board".into(), 1).await.unwrap_err().into();
            assert_eq!(failure.downcast_ref::<CanvasError>().unwrap().status, 404);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn classifies_s_without_masking_systemic_failures() {
    use std::path::PathBuf;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            for id in ["healthy", "unreadable"] {
                store.create(id.into(), content("Work")).await.unwrap();
            }
            for (errno, isolated) in [
                (libc::EACCES, true),
                (libc::EPERM, true),
                (libc::EIO, false),
                (libc::EMFILE, false),
            ] {
                let read = async |path: PathBuf| {
                    if path.file_name().unwrap() == "unreadable.json" {
                        return Err(std::io::Error::from_raw_os_error(errno));
                    }
                    fs::read(path).await
                };
                let listing = store.list_with(&read).await;
                if isolated {
                    let listing = listing.unwrap();
                    assert_eq!(listing.unavailable_ids, ["unreadable"]);
                    assert_eq!(listing.canvases.len(), 1);
                    assert_eq!(listing.canvases[0].id, "healthy");
                    assert_eq!(
                        code(store.get_with("unreadable", &read).await.unwrap_err()),
                        "CANVAS_CORRUPT"
                    );
                } else {
                    let failure: Box<dyn Error> = listing.unwrap_err().into();
                    assert_eq!(
                        failure
                            .downcast_ref::<std::io::Error>()
                            .unwrap()
                            .raw_os_error(),
                        Some(errno)
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn reports_unreadable_boards_without_blocking_healthy_boards_or_overwriting_damaged_data() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            store
                .create("healthy".into(), content("Work"))
                .await
                .unwrap();
            let directory = root.path().join("chat-canvases");
            let damaged = directory.join("damaged.json");
            fs::write(&damaged, b"{broken").await.unwrap();
            fs::write(directory.join("backup copy.json"), b"{unrelated")
                .await
                .unwrap();
            let listing = store.list().await.unwrap();
            assert_eq!(listing.unavailable_ids, ["damaged"]);
            assert_eq!(listing.canvases.len(), 1);
            assert_eq!(listing.canvases[0].id, "healthy");
            store.create("new".into(), content("New")).await.unwrap();
            assert_eq!(
                code(
                    store
                        .create("damaged".into(), content("Replacement"))
                        .await
                        .unwrap_err()
                ),
                "CANVAS_CORRUPT"
            );
            assert_eq!(fs::read(damaged).await.unwrap(), b"{broken");
        })
        .await;
}

#[tokio::test]
async fn counts_unreadable_board_identities_toward_the_catalog_limit() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            store
                .create("healthy".into(), content("Work"))
                .await
                .unwrap();
            let directory = root.path().join("chat-canvases");
            for index in 0..CANVAS_MAX_COUNT - 1 {
                fs::write(directory.join(format!("damaged-{index}.json")), b"{broken")
                    .await
                    .unwrap();
            }
            assert_eq!(
                code(
                    store
                        .create("overflow".into(), content("Work"))
                        .await
                        .unwrap_err()
                ),
                "CANVAS_LIMIT"
            );
            assert!(!directory.join("overflow.json").exists());
        })
        .await;
}

#[tokio::test]
async fn persists_each_board_separately_and_survives_new_store_instances() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            assert_eq!(
                wire(&store.list().await.unwrap()),
                json!({"canvases":[],"unavailableIds":[]})
            );
            let created = store.create("a".into(), content("Work")).await.unwrap();
            let other = store.create("b".into(), content("Other")).await.unwrap();
            let updated = store
                .update("a".into(), 1, content("Renamed"))
                .await
                .unwrap();
            assert_eq!(updated.revision, 2);
            assert_eq!(open(root.path()).get("a").await.unwrap(), updated);
            assert_eq!(store.get("b").await.unwrap(), other);
            let file: Value = json::from_slice(
                &fs::read(root.path().join("chat-canvases/a.json"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(file, wire(&updated));
            assert_eq!(
                code(
                    store
                        .remove("a".into(), created.revision)
                        .await
                        .unwrap_err()
                ),
                "CANVAS_CONFLICT"
            );
            store.remove("a".into(), updated.revision).await.unwrap();
            let listing = store.list().await.unwrap();
            assert_eq!(listing.canvases.len(), 1);
            assert_eq!(listing.canvases[0].id, "b");
        })
        .await;
}

#[tokio::test]
async fn keeps_client_ids_separate_from_the_catalog_lock() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = open(root.path());
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                assert_eq!(
                    store
                        .create("catalog".into(), content("Work"))
                        .await
                        .unwrap()
                        .id,
                    "catalog"
                );
                assert_eq!(
                    store
                        .update("catalog".into(), 1, content("Updated"))
                        .await
                        .unwrap()
                        .revision,
                    2
                );
                store.remove("catalog".into(), 2).await.unwrap();
            })
            .await
            .unwrap();
            assert!(store.list().await.unwrap().canvases.is_empty());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn isolates_directories_and_symlink_loops_named_as_canvas_files() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            store
                .create("healthy".into(), content("Canvas"))
                .await
                .unwrap();
            let directory = root.path().join("chat-canvases");
            fs::create_dir(directory.join("directory.json"))
                .await
                .unwrap();
            fs::symlink("loop.json", directory.join("loop.json"))
                .await
                .unwrap();
            let catalog = store.list().await.unwrap();
            assert_eq!(catalog.unavailable_ids, ["directory", "loop"]);
            assert_eq!(catalog.canvases.len(), 1);
            assert_eq!(catalog.canvases[0].id, "healthy");
            for id in catalog.unavailable_ids {
                assert_eq!(code(store.get(&id).await.unwrap_err()), "CANVAS_CORRUPT");
                assert_eq!(
                    code(store.create(id, content("Canvas")).await.unwrap_err()),
                    "CANVAS_CORRUPT"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn returns_deletion_404_before_any_canvas_directory_exists() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let error: Box<dyn std::error::Error> =
                store.remove("absent".into(), 1).await.unwrap_err().into();
            let error = error.downcast_ref::<CanvasError>().unwrap();
            assert_eq!((error.status, error.code), (404, "CANVAS_NOT_FOUND"));
            assert!(
                !fs::try_exists(root.path().join("chat-canvases"))
                    .await
                    .unwrap()
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_path_traversal_and_never_overwrites_malformed_or_future_documents() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let error: Box<dyn std::error::Error> =
                store.get("../outside").await.unwrap_err().into();
            let error = error.downcast_ref::<CanvasError>().unwrap();
            assert_eq!((error.status, error.code), (400, "CANVAS_INVALID"));
            store
                .create("board".into(), content("Canvas"))
                .await
                .unwrap();
            let path = root.path().join("chat-canvases/board.json");
            for raw in [b"{broken".as_slice(), br#"{"version":99}"#] {
                fs::write(&path, raw).await.unwrap();
                let error = store
                    .update("board".into(), 1, content("Replacement"))
                    .await
                    .unwrap_err();
                assert_eq!(code(error), "CANVAS_CORRUPT");
                assert_eq!(fs::read(&path).await.unwrap(), raw);
            }
        })
        .await;
}

#[tokio::test]
async fn unavailable_entries_are_preserved_and_count_toward_the_shared_limit() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("chat-canvases");
            fs::create_dir(&dir).await.unwrap();
            for index in 0..CANVAS_MAX_COUNT - 1 {
                fs::write(dir.join(format!("corrupt-{index}.json")), b"[not json")
                    .await
                    .unwrap();
            }
            fs::write(dir.join("not.a.canvas.json"), b"ignored")
                .await
                .unwrap();
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let (first, second) = tokio::join!(
                store.create("first".into(), content("First")),
                store.create("second".into(), content("Second")),
            );
            let failure = match (first, second) {
                (Ok(_), Err(error)) | (Err(error), Ok(_)) => error,
                _ => panic!("expected exactly one canvas to occupy the last slot"),
            };
            assert_eq!(code(failure), "CANVAS_LIMIT");
            let listing = store.list().await.unwrap();
            assert_eq!(listing.canvases.len(), 1);
            assert_eq!(listing.unavailable_ids.len(), CANVAS_MAX_COUNT - 1);
            assert_eq!(
                &listing.unavailable_ids[..3],
                ["corrupt-0", "corrupt-1", "corrupt-10"]
            );
            assert_eq!(
                code(store.get("corrupt-0").await.unwrap_err()),
                "CANVAS_CORRUPT"
            );
            assert_eq!(
                fs::read(dir.join("corrupt-0.json")).await.unwrap(),
                b"[not json"
            );
        })
        .await;
}
