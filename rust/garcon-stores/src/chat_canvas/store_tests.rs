use std::{path::Path, process::Command};

use garcon_contract::chat_canvas::parse_canvas_content;
use garcon_js::ManualClock;
use serde::Serialize;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/canvas-disk.ts");

fn run_bun(operation: &str, directory: &Path) -> Value {
    let version = Command::new("bun").arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), "1.4.3");
    let output = Command::new("bun")
        .arg(ORACLE)
        .arg(operation)
        .arg(directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    json::from_slice(&output.stdout).unwrap()
}

fn wire(value: &impl Serialize) -> Value {
    json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
}

fn content(title: &str) -> CanvasContent {
    parse_canvas_content(&json!({"title":title,"nodes":[],"connections":[]})).unwrap()
}

fn code(error: Box<dyn Error>) -> &'static str {
    error.downcast_ref::<CanvasError>().unwrap().code
}

#[tokio::test]
async fn bun_and_rust_read_each_others_canvas_files() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let bun = run_bun("write", root.path());
            let store =
                CanvasStore::new(root.path().to_str().unwrap(), Rc::new(ManualClock::new(0)));
            let current = store.get("fixture").await.unwrap();
            assert_eq!(wire(&current), bun["canvas"]);
            assert_eq!(wire(&store.list().await.unwrap()), bun["list"]);
            let path = root.path().join("chat-canvases/fixture.json");
            assert_eq!(
                fs::read_to_string(&path).await.unwrap(),
                bun["disk"].as_str().unwrap()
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
            let reread = run_bun("read", root.path());
            assert_eq!(wire(&next), reread["canvas"]);
            assert_eq!(wire(&store.list().await.unwrap()), reread["list"]);
            assert_eq!(
                fs::read_to_string(&path).await.unwrap(),
                reread["disk"].as_str().unwrap()
            );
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
            let error = store.remove("absent".into(), 1).await.unwrap_err();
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
            let error = store.get("../outside").await.unwrap_err();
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
