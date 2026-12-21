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
    let writer = candidate_writer();
    assert!(writer.find("file.sync_all().await").unwrap() < writer.find("fs::rename(").unwrap());
}

#[test]
fn syncs_the_parent_directory_after_the_atomic_rename() {
    let writer = candidate_writer();
    assert!(
        writer.find("fs::rename(").unwrap() < writer.find("sync_directory(dir).await").unwrap()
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
