const SOURCE: &str = include_str!("../json_file_store.rs");

fn candidate_writer() -> &'static str {
    SOURCE
        .split_once("async fn write_candidate(")
        .unwrap()
        .1
        .split_once("pub async fn sync_directory(")
        .unwrap()
        .0
}

#[test]
fn syncs_the_temp_file_before_the_atomic_rename() {
    let existing = SOURCE
        .split_once("async fn write_existing(")
        .unwrap()
        .1
        .split_once("async fn reserve_candidate(")
        .unwrap()
        .0;
    assert!(
        existing.find("reserve_candidate(").unwrap() < existing.find("write_candidate(").unwrap()
    );
    let reserve = SOURCE.split_once("async fn reserve_candidate(").unwrap().1;
    assert!(reserve.find("write_temporary(").is_some());
    assert!(candidate_writer().contains("place(temporary_path, payload, file_path, placement)"));
    let place = SOURCE.split_once("async fn place(").unwrap().1;
    assert!(place.contains("fs::rename(temporary_path, file_path)"));
    let temporary = SOURCE
        .split_once("async fn write_temporary(")
        .unwrap()
        .1
        .split_once("enum Placement")
        .unwrap()
        .0;
    assert!(temporary.contains("file.sync_all().await"));
}

#[tokio::test]
async fn private_json_creation_never_replaces_an_existing_file() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let store = JsonFileStore::default();
    assert!(
        store
            .create_private_json(&path, &[1], async || Ok(()))
            .await
            .unwrap()
    );
    assert_eq!(fs::read_to_string(&path).await.unwrap(), "[\n  1\n]\n");
    assert!(
        !store
            .create_private_json(&path, &[2], async || Ok(()))
            .await
            .unwrap()
    );
    assert_eq!(fs::read_to_string(&path).await.unwrap(), "[\n  1\n]\n");
    let mut names = Vec::new();
    let mut entries = fs::read_dir(root.path()).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    assert_eq!(names, ["state.json"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(&path).await.unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        assert_eq!(metadata.nlink(), 1);
    }
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn a_file_replaced_before_the_rename_is_kept_instead_of_overwritten() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let config = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(
        config.path(),
        &[private_file::secure_directory::PrivateFileName::new("credentials").unwrap()],
    )
    .await
    .unwrap();
    let store = JsonFileStore::default();
    store
        .create_private_json(&path, &[1], async || Ok(()))
        .await
        .unwrap();
    fs::write(&path, "[1]").await.unwrap();
    let stored = StoredContents::of_private_json(&[1]).unwrap();
    let check = ReplacementCheck::new(&stored, &directory, Vec::new());
    store.replace_json(&path, &[2], &check).await.unwrap();
    let stored = StoredContents::of_private_json(&[2]).unwrap();
    let check = ReplacementCheck::new(&stored, &directory, Vec::new());
    for foreign in [Some("[\n  1\n]\n"), None] {
        let mut gate = testing::hold_rename(&path, 0);
        let replacement = async {
            (&mut gate.entered).await.unwrap();
            match foreign {
                Some(text) => std::fs::write(&path, text).unwrap(),
                None => std::fs::remove_file(&path).unwrap(),
            }
            gate.release.send(Ok(())).unwrap();
        };
        let (written, ()) = tokio::join!(store.replace_json(&path, &[3], &check), replacement);
        let error = written.unwrap_err();
        assert!(matches!(
            error.refusal(),
            Some(ReplacementRefusal::Superseded(_))
        ));
        assert!(!error.renamed);
        assert_eq!(fs::read_to_string(&path).await.ok().as_deref(), foreign);
        assert_eq!(
            std::fs::read_dir(root.path()).unwrap().count(),
            usize::from(foreign.is_some())
        );
        std::fs::write(&path, "[\n  2\n]\n").unwrap();
    }
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn a_staged_file_altered_before_publication_is_never_published() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let config = tempfile::tempdir().unwrap();
    let directory = SecureDirectory::open(
        config.path(),
        &[private_file::secure_directory::PrivateFileName::new("credentials").unwrap()],
    )
    .await
    .unwrap();
    let store = JsonFileStore::default();
    let alter = || {
        testing::change_before_rename(testing::hold_rename(&path, 0), || {
            let staged = std::fs::read_dir(root.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|entry| entry.extension().is_some_and(|name| name == "tmp"))
                .unwrap();
            std::fs::remove_file(&staged).unwrap();
            std::fs::write(&staged, "[9]").unwrap();
        })
    };
    let (created, ()) = tokio::join!(
        store.create_private_json(&path, &[1], async || Ok(())),
        alter()
    );
    let error = created.unwrap_err().to_string();
    assert!(error.contains("altered before"), "{error}");
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);

    store
        .create_private_json(&path, &[1], async || Ok(()))
        .await
        .unwrap();
    let before = fs::read(&path).await.unwrap();
    let stored = StoredContents::of_private_json(&[1]).unwrap();
    let check = ReplacementCheck::new(&stored, &directory, Vec::new());
    let (replaced, ()) = tokio::join!(store.replace_json(&path, &[2], &check), alter());
    let error = replaced.unwrap_err();
    assert!(!error.renamed);
    assert!(error.to_string().contains("altered before"), "{error}");
    assert_eq!(fs::read(&path).await.unwrap(), before);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn a_file_that_replaced_a_corrupt_one_is_never_quarantined() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let store = JsonFileStore::default();
    fs::write(&path, "[1]").await.unwrap();
    let error = store
        .read_regular_json_state_file(
            &path,
            || (),
            |_, _| {
                std::fs::write(&path, "[2]").unwrap();
                Err("synthetic corruption".into())
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("was replaced"), "{error}");
    assert_eq!(fs::read_to_string(&path).await.unwrap(), "[2]");
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    let error = store
        .read_regular_json_state_file(&path, || (), |_, _| Err("synthetic corruption".into()))
        .await
        .unwrap_err();
    assert!(matches!(error, ReadJsonStateError::Corrupt(_)));
    assert!(!fs::try_exists(&path).await.unwrap());
}

#[tokio::test]
async fn a_corrupt_file_is_never_quarantined_once_its_path_cannot_be_read_again() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    fs::write(&path, "[1]").await.unwrap();
    let error = JsonFileStore::default()
        .read_regular_json_state_file(
            &path,
            || (),
            |_, _| {
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
                Err("synthetic corruption".into())
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(error, ReadJsonStateError::Io(_)), "{error}");
    assert!(error.to_string().contains("was replaced"), "{error}");
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn stored_contents_never_equal_a_file_with_a_repeated_member() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let stored = StoredContents::of_private_json(&serde_json::json!({"a": 2})).unwrap();
    for (text, equal) in [
        (r#"{ "a" : 2 }"#, true),
        (r#"{"a":1,"a":2}"#, false),
        (r#"{"a":2,"\u0061":2}"#, false),
    ] {
        fs::write(&path, text).await.unwrap();
        assert_eq!(stored.matches(&path).await, equal, "{text}");
    }
}

#[tokio::test]
async fn stored_contents_never_equal_a_file_with_an_unpaired_surrogate() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.json");
    let stored = StoredContents::of_private_json(&["\u{fffd}"]).unwrap();
    for (text, equal) in [
        ("[ \"\u{fffd}\" ]", true),
        (r#"["\ufffd"]"#, true),
        (r#"["\ud800"]"#, false),
    ] {
        fs::write(&path, text).await.unwrap();
        assert_eq!(stored.matches(&path).await, equal, "{text}");
    }
}

#[test]
fn syncs_the_parent_directory_after_the_atomic_rename() {
    let writer = candidate_writer();
    assert!(
        writer
            .find("place(temporary_path, payload, file_path, placement)")
            .unwrap()
            < writer.find("sync_directory(dir).await").unwrap()
    );
    let sync = SOURCE.split_once("pub async fn sync_directory(").unwrap().1;
    let sync = sync.split_once("#[cfg(test)]").unwrap().0;
    assert!(sync.contains("directory.sync_all().await"));
}

#[tokio::test]
async fn atomic_write_to_existing_directory_does_not_recreate_a_retired_parent() {
    use super::*;

    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("chat");
    fs::create_dir(&directory).await.unwrap();
    let path = directory.join("state.json");
    let store = JsonFileStore::default();
    store
        .write_file_atomic_in_existing_directory(
            path.to_str().unwrap(),
            b"old",
            FileAccess::OwnerOnly,
        )
        .await
        .unwrap();
    let retired = root.path().join("retired");
    fs::rename(&directory, &retired).await.unwrap();

    assert!(matches!(
        store.write_file_atomic_in_existing_directory(path.to_str().unwrap(), b"new", FileAccess::OwnerOnly).await,
        Err(WriteFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound
    ));
    assert!(!fs::try_exists(&directory).await.unwrap());
    assert_eq!(fs::read(retired.join("state.json")).await.unwrap(), b"old");
}

#[test]
fn unobserved_atomic_writes_keep_send_futures() {
    use super::{FileAccess, JsonFileStore, JsonWriteOptions, Path};

    fn require_send(_: impl Send) {}

    let store = JsonFileStore::default();
    let path = Path::new("synthetic.json");
    require_send(store.write_file_atomic(path, b"{}", FileAccess::OwnerOnly));
    require_send(store.write_json_file_atomic(path, &(), JsonWriteOptions::default()));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn quarantine_lookup_distinguishes_native_basenames_with_the_same_lossy_text() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::{JsonFileStore, fs, newest_quarantine_path, with_suffix};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(OsStr::from_bytes(b"state-\xff.json"));
    let other = dir.path().join(OsStr::from_bytes(b"state-\xfe.json"));
    assert_eq!(path.to_string_lossy(), other.to_string_lossy());

    let other_quarantine = with_suffix(&other, ".corrupt-20260102T000000000Z-abcdef12");
    fs::write(&other_quarantine, b"{").await.unwrap();
    let value = JsonFileStore::default()
        .read_json_state_file(&path, || 0, |_| Ok(1))
        .await
        .unwrap();
    assert_eq!(value, 0);

    let quarantine = with_suffix(&path, ".corrupt-20260101T000000000Z-abcdef12");
    fs::write(&quarantine, b"{").await.unwrap();
    assert_eq!(
        newest_quarantine_path(&path).await.unwrap(),
        Some(quarantine)
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_candidate_write_preserves_the_target_and_discards_the_candidate() {
    use super::*;
    use garcon_cases::child_test::{file_size_limited_test_dir, run_file_size_limited_test};

    const TARGET: &str = "state.json";
    const PREVIOUS: &[u8] = b"{\"value\":1}\n";
    if let Some(dir) = file_size_limited_test_dir() {
        let path = dir.join(TARGET);
        let result = JsonFileStore::default()
            .write_file_atomic(&path, b"{\"value\":2}\n", FileAccess::ProcessDefault)
            .await;
        let bytes = fs::read(path).await.unwrap();
        assert!(
            matches!(&result, Err(WriteFileError::Io(error)) if error.kind() == io::ErrorKind::FileTooLarge),
            "expected the candidate write error, got {result:?}; installed bytes: {bytes:?}"
        );
        assert_eq!(bytes, PREVIOUS);
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(TARGET), PREVIOUS).await.unwrap();
    run_file_size_limited_test(
        "json_file_store::tests::failed_candidate_write_preserves_the_target_and_discards_the_candidate",
        dir.path(),
    )
    .await;
}

#[tokio::test]
async fn atomic_writer_traits_persist_private_files_and_report_rename_phase() {
    use super::*;

    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("state.json");
    let store = JsonFileStore::default();
    store
        .write_json(&json_path, &serde_json::json!({"ok": true}))
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(&json_path).await.unwrap(),
        "{\n  \"ok\": true\n}\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&json_path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&json_path, std::fs::Permissions::from_mode(0o644))
            .await
            .unwrap();
        repair_private_permissions(
            &json_path,
            &crate::log::create_logger("test"),
            "test",
            "state.json",
        )
        .await;
        assert_eq!(
            fs::metadata(&json_path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let blocked = dir.path().join("blocked");
    fs::create_dir(&blocked).await.unwrap();
    let pre_rename = store.write_bytes(&blocked, b"{}\n").await.unwrap_err();
    assert!(!pre_rename.renamed);
    assert!(matches!(
        pre_rename.cause.downcast_ref::<WriteFileError>(),
        Some(WriteFileError::Atomic(error)) if !error.renamed
    ));
}

#[test]
fn path_operations_match_the_javascript_path_helpers_for_joined_state_files() {
    use std::path::Path;

    use garcon_js::path::native;

    use super::{QUARANTINE_INFIX, containing_dir, file_name_text, with_suffix};

    #[cfg(not(windows))]
    let directories = [
        "/",
        "/workspace",
        "/workspace/",
        "/workspace//nested",
        "/workspace/./nested",
        "/workspace/a/../nested",
        "/caf\u{e9}/d\u{f6}r",
        "relative",
        "relative/nested",
        "./relative",
        "../relative",
        ".",
        "",
    ];
    #[cfg(windows)]
    let directories = [
        "C:\\",
        "C:\\workspace",
        "C:/workspace",
        "C:\\workspace\\\\nested",
        "C:\\workspace\\.\\nested",
        "C:\\workspace\\a\\..\\nested",
        "\\\\server\\share",
        "\\\\server\\share\\dir",
        "relative\\nested",
        ".\\relative",
        "..\\relative",
        ".",
        "",
    ];
    for directory in directories {
        for name in ["state.json", "caf\u{e9}.json"] {
            let file = native::join(&[directory, name]);
            let path = Path::new(&file);
            let dirname = native::dirname(&file);
            assert_eq!(
                containing_dir(path).to_str(),
                Some(dirname.as_str()),
                "{file}"
            );
            assert_eq!(file_name_text(path), native::basename(&file), "{file}");
            for sibling in [
                format!("{name}{QUARANTINE_INFIX}20260101T000000000Z-abcdef12"),
                format!(".{name}.4242.00000000-0000-4000-8000-000000000000.tmp"),
            ] {
                assert_eq!(
                    path.with_file_name(&sibling).to_str(),
                    Some(native::join(&[&dirname, &sibling]).as_str()),
                    "{file} {sibling}"
                );
            }
            let quarantine = with_suffix(
                path,
                &format!("{QUARANTINE_INFIX}20260101T000000000Z-abcdef12"),
            );
            assert_eq!(
                quarantine.to_str(),
                Some(format!("{file}{QUARANTINE_INFIX}20260101T000000000Z-abcdef12").as_str()),
                "{file}"
            );
            assert_eq!(path.display().to_string(), file);
        }
    }
}

#[test]
fn a_corrupt_state_file_resolves_bare_and_through_the_read_error() {
    use super::*;

    let corrupt = || {
        CorruptStateFileError::new(
            Path::new("/synthetic/state.json"),
            None,
            "Synthetic parse failure".into(),
        )
    };
    let errors: [(Box<dyn Error>, bool); 6] = [
        (Box::new(corrupt()), true),
        (Box::new(ReadJsonStateError::Corrupt(corrupt())), true),
        (
            Box::new(ReadJsonStateError::Io(io::Error::other(
                "Synthetic read failure",
            ))),
            false,
        ),
        (Box::new(ReadJsonStateError::Clock(InvalidTimeValue)), false),
        (Box::new(io::Error::other("Synthetic read failure")), false),
        ("Synthetic string failure".into(), false),
    ];
    for (error, expected) in errors {
        assert_eq!(
            as_corrupt_state_file_error(error.as_ref()).map(|corrupt| corrupt.file_path.as_str()),
            expected.then_some("/synthetic/state.json"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn a_state_file_restored_between_the_read_and_the_entry_check_is_read_again() {
    use std::cell::Cell;

    use super::{EntryKind, StateBytes, io, read_state_bytes};

    let path = std::path::Path::new("/synthetic/state.json");
    let reads = Cell::new(0);
    let read = async |_: &std::path::Path| {
        reads.set(reads.get() + 1);
        if reads.get() == 1 {
            Err(io::Error::from(io::ErrorKind::NotFound))
        } else {
            Ok(b"{}".to_vec())
        }
    };
    let entry = async |_: &std::path::Path| Ok(EntryKind::Other);
    assert!(matches!(
        read_state_bytes(path, read, entry).await.unwrap(),
        StateBytes::Present(raw) if raw == b"{}"
    ));
    assert_eq!(reads.get(), 2);

    let missing = async |_: &std::path::Path| Err(io::Error::from(io::ErrorKind::NotFound));
    let dangling = async |_: &std::path::Path| Ok(EntryKind::SymbolicLink);
    assert!(
        read_state_bytes(path, missing, dangling)
            .await
            .unwrap_err()
            .to_string()
            .contains("symbolic link to a missing target")
    );
    let absent = async |_: &std::path::Path| Err(io::Error::from(io::ErrorKind::NotFound));
    assert!(matches!(
        read_state_bytes(path, missing, absent).await.unwrap(),
        StateBytes::Missing(_)
    ));
    let flapping = async |_: &std::path::Path| Ok(EntryKind::Other);
    assert!(
        read_state_bytes(path, missing, flapping)
            .await
            .unwrap_err()
            .to_string()
            .contains("kept changing")
    );
    let denied = async |_: &std::path::Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
    assert!(read_state_bytes(path, missing, denied).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn the_entry_check_distinguishes_a_symbolic_link_from_a_regular_file() {
    use super::{EntryKind, entry_kind};

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("state.json");
    let link = root.path().join("link.json");
    std::fs::write(&file, "{}").unwrap();
    std::os::unix::fs::symlink(root.path().join("missing.json"), &link).unwrap();
    assert_eq!(entry_kind(&file).await.unwrap(), EntryKind::Other);
    assert_eq!(entry_kind(&link).await.unwrap(), EntryKind::SymbolicLink);
    assert!(entry_kind(&root.path().join("absent.json")).await.is_err());
}

#[tokio::test]
async fn candidate_collisions_never_truncate_or_remove_a_foreign_temporary_file() {
    use std::cell::Cell;

    use super::*;

    let root = tempfile::tempdir().unwrap();
    let colliding = Uuid::from_u128(1);
    let fresh = Uuid::from_u128(2);
    let foreign = |name: &str| {
        root.path()
            .join(format!(".{name}.{}.{colliding}.tmp", std::process::id()))
    };
    for name in ["created.json", "replaced.json"] {
        std::fs::write(foreign(name), "foreign").unwrap();
    }
    let calls = Cell::new(0);
    let store = JsonFileStore::new(SystemClock, || {
        calls.set(calls.get() + 1);
        if calls.get() % 2 == 1 {
            colliding
        } else {
            fresh
        }
    });
    assert!(
        store
            .create_private_json(&root.path().join("created.json"), &[1], async || Ok(()))
            .await
            .unwrap()
    );
    store
        .write_json_file_atomic(&root.path().join("replaced.json"), &[2], PRIVATE_JSON)
        .await
        .unwrap();
    for (name, content) in [
        ("created.json", "[\n  1\n]\n"),
        ("replaced.json", "[\n  2\n]\n"),
    ] {
        assert_eq!(fs::read_to_string(foreign(name)).await.unwrap(), "foreign");
        assert_eq!(
            fs::read_to_string(root.path().join(name)).await.unwrap(),
            content
        );
    }

    let always = JsonFileStore::new(SystemClock, || colliding);
    std::fs::write(foreign("created.json.next"), "foreign").unwrap();
    let refused = always
        .create_private_json(
            &root.path().join("created.json.next"),
            &[3],
            async || Ok(()),
        )
        .await;
    assert!(refused.is_err());
    assert!(!root.path().join("created.json.next").exists());
    assert_eq!(
        fs::read_to_string(foreign("created.json.next"))
            .await
            .unwrap(),
        "foreign"
    );
    std::fs::write(
        root.path().join(format!(
            ".blocked.json.{}.{colliding}.tmp",
            std::process::id()
        )),
        "foreign",
    )
    .unwrap();
    let blocked = always
        .write_json_file_atomic(&root.path().join("blocked.json"), &[4], PRIVATE_JSON)
        .await;
    assert!(
        matches!(blocked, Err(WriteFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert!(!root.path().join("blocked.json").exists());
    assert_eq!(
        fs::read_to_string(root.path().join(format!(
            ".blocked.json.{}.{colliding}.tmp",
            std::process::id()
        )))
        .await
        .unwrap(),
        "foreign"
    );
}
