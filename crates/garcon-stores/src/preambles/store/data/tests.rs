use super::*;
use garcon_base::{
    json_file_store::testing::hold_rename,
    reference_retention::{ReferenceLease, RetainReferences},
};
use garcon_contract::preambles::normalize_preamble;
use serde_json::json;
use tokio::task::LocalSet;

const ID: &str = "11111111-1111-4111-8111-111111111111";

fn retain() -> RetainReferences {
    Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))
}

async fn store(root: &Path) -> Rc<PreambleStore> {
    let store = PreambleStore::open(root).await.unwrap();
    let source = r#"preamble(name="Example", groups={"default":{"guidance":"Hello"}})"#;
    let entry = normalize_preamble(&json!({
        "id":ID, "enabled":true,"title":"Example","content":"","script":source,"scope":{"type":"global"},
        "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z"
    })).unwrap();
    store.create(entry, 0, retain()).await.unwrap();
    store
}

fn write(key: &str, text: &str, chat: &str) -> DataChange {
    DataChange::Write {
        key: key.into(),
        expected: None,
        value: Some(ScriptValue::String(text.into())),
        chat_id: Some(ChatId::parse_str(chat).unwrap()),
    }
}

#[tokio::test]
async fn two_chats_merge_unrelated_keys_and_reject_stale_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path()).await;
            let a = "1700000000000001";
            let b = "1700000000000002";
            let (first, second) = tokio::join!(
                store.preamble_data(ID.into(), write("a", "one", a)),
                store.preamble_data(ID.into(), write("b", "two", b))
            );
            first.unwrap();
            second.unwrap();
            assert_eq!(store.preamble_values(ID).await.unwrap().len(), 2);
            let (first, second) = tokio::join!(
                store.preamble_data(ID.into(), write("shared", "one", a)),
                store.preamble_data(ID.into(), write("shared", "two", b))
            );
            assert_ne!(first.is_ok(), second.is_ok());
            assert_eq!(store.preamble_values(ID).await.unwrap().len(), 3);
        })
        .await;
}

#[tokio::test]
async fn failed_swap_preserves_the_file_and_removal_fences_late_calls() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path()).await;
            let chat = "1700000000000001";
            store
                .preamble_data(ID.into(), write("a", "one", chat))
                .await
                .unwrap();
            let path = store.data_path(ID, true).await.unwrap();
            let before = fs::read(&path).await.unwrap();
            let gate = hold_rename(&path, 0);
            let (result, ()) = tokio::join!(
                store.preamble_data(ID.into(), write("b", "two", chat)),
                async {
                    gate.entered.await.unwrap();
                    gate.release
                        .send(Err(std::io::Error::other("refused")))
                        .unwrap();
                }
            );
            assert!(result.is_err_and(|error| !write_uncertain(&error)));
            assert_eq!(fs::read(&path).await.unwrap(), before);
            let fault =
                garcon_base::json_file_store::testing::fail_directory_sync(path.parent().unwrap());
            let uncertain = store
                .preamble_data(ID.into(), write("b", "two", chat))
                .await;
            drop(fault);
            assert!(uncertain.is_err_and(|error| write_uncertain(&error)));
            assert_eq!(store.preamble_values(ID).await.unwrap().len(), 2);

            let late = write("b", "two", chat);
            store.remove(ID.into(), 1, retain()).await.unwrap();
            assert!(store.preamble_data(ID.into(), late).await.is_err());
            assert!(!path.parent().unwrap().exists());
        })
        .await;
}

#[test]
fn key_value_and_total_limits_count_encoded_bytes() {
    assert!(check_key(&"é".repeat(64)).is_ok());
    for key in ["", "x\n", &"é".repeat(65)] {
        assert!(check_key(key).is_err());
    }
    for text in [
        "null",
        "[null]",
        "{",
        "1234567890123456789-",
        "\"unfinished\\",
    ] {
        assert_eq!(
            parse_value(PreambleDataValue::Json(text.into()))
                .unwrap_err()
                .to_string(),
            "Enter valid JSON without null values or duplicate keys."
        );
    }
    for text in [
        "9223372036854775808",
        "18446744073709551616",
        "[-9223372036854775809]",
        r#"{"n":999999999999999999999999}"#,
    ] {
        assert_eq!(
            parse_value(PreambleDataValue::Json(text.into()))
                .unwrap_err()
                .to_string(),
            "Whole numbers must fit in a signed 64-bit integer.",
            "{text}"
        );
    }
    assert!(check_value(&ScriptValue::String("x".repeat(VALUE_LIMIT - 1))).is_err());
    let mut file = File::empty();
    file.apply(write("a", &"x".repeat(VALUE_LIMIT - 2), "1700000000000001"))
        .unwrap();
    file.apply(write(
        "b",
        &"x".repeat(VALUE_LIMIT - 13),
        "1700000000000002",
    ))
    .unwrap();
    assert_eq!(file.validate().unwrap(), TOTAL_LIMIT);
    file.apply(write("c", "x", "1700000000000001")).unwrap();
    assert!(file.validate().is_err());
}

#[tokio::test]
async fn orphaned_data_reserves_the_folder_for_its_original_preamble() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("preambles").join(ID);
    fs::create_dir_all(&dir).await.unwrap();
    let data = dir.join("data.json");
    fs::write(&data, b"unknown").await.unwrap();
    let store = PreambleStore::open(root.path()).await.unwrap();
    assert!(store.occupied_folders.contains(ID));
    assert_eq!(fs::read(data).await.unwrap(), b"unknown");
}

#[tokio::test]
async fn corrupt_entries_require_an_explicit_reset_with_a_fresh_revision() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path()).await;
            let path = store.data_path(ID, true).await.unwrap();
            let entry = r#"{"value":1,"updatedAt":"2026-01-01T00:00:00.000Z","chatId":null}"#;
            let raw =
                format!(r#"{{"version":1,"revision":1,"entries":{{"x":{entry},"x":{entry}}}}}"#);
            fs::write(&path, raw).await.unwrap();
            assert!(store.preamble_values(ID).await.is_err());
            store
                .preamble_data(ID.into(), DataChange::Clear(None))
                .await
                .unwrap();
            assert!(
                store
                    .preamble_data(ID.into(), DataChange::Clear(JsSafeU64::new(1)))
                    .await
                    .is_err()
            );
        })
        .await;
}

#[tokio::test]
async fn edited_source_is_distinct_from_a_group_with_no_data_calls() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path()).await;
            let mut selected = store.snapshot().preambles[0]
                .definition
                .script
                .as_ref()
                .unwrap()
                .library()
                .unwrap()
                .select(ID, "default")
                .unwrap();
            assert!(matches!(store.data_access(&selected), Ok(None)));
            selected.source.push_str("\nreturn 1");
            assert!(store.data_access(&selected).is_err());
        })
        .await;
}
