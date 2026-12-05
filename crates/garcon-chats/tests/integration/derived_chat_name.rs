//! Ports `legacy/server/controller/settings/__tests__/derived-chat-name.test.js`. It
//! lives here because the store takes the title resolver as a parameter and
//! `garcon-chats` owns the resolver the controller passes.

use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use garcon_chats::chat_title::resolve_chat_title;
use garcon_contract::chat_id::ChatId;
use garcon_stores::settings::{LocalSettingsStore, LocalSettingsStoreOptions};

const SOURCE: &str = "1000000000000001";
const TARGET: &str = "1000000000000002";
const THIRD: &str = "1000000000000003";
const FOURTH: &str = "1000000000000004";
const FIFTH: &str = "1000000000000005";

/// The original's `chatIds` registry and `firstMessages` metadata.
struct Names {
    settings: Rc<LocalSettingsStore>,
    chat_ids: RefCell<Vec<ChatId>>,
    first_messages: RefCell<HashMap<ChatId, String>>,
}

impl Names {
    async fn open(root: &Path) -> Self {
        Self {
            settings: reopen(root).await,
            chat_ids: RefCell::new(vec![SOURCE.parse().unwrap(), TARGET.parse().unwrap()]),
            first_messages: RefCell::new(HashMap::new()),
        }
    }

    fn add_chat(&self, id: &str) {
        self.chat_ids.borrow_mut().push(id.parse().unwrap());
    }

    fn drop_chat(&self, id: &str) {
        self.chat_ids
            .borrow_mut()
            .retain(|chat| chat.as_str() != id);
    }

    fn set_first_message(&self, id: &str, message: &str) {
        self.first_messages
            .borrow_mut()
            .insert(id.parse().unwrap(), message.into());
    }

    async fn set_name(&self, chat: &str, title: &str) {
        self.settings.set_session_name(chat, title).await.unwrap();
    }

    async fn name_child(&self, chat: &str, source: &str) -> String {
        let chat_ids = self.chat_ids.borrow().clone();
        let first_messages = self.first_messages.borrow().clone();
        self.settings
            .set_derived_session_name(
                &chat.parse().unwrap(),
                &source.parse().unwrap(),
                || chat_ids,
                |id, name| {
                    resolve_chat_title(name, first_messages.get(id).map(String::as_str)).to_owned()
                },
            )
            .await
            .unwrap()
    }
}

async fn reopen(root: &Path) -> Rc<LocalSettingsStore> {
    LocalSettingsStore::open(root.to_str().unwrap(), LocalSettingsStoreOptions::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn fits_and_disambiguates_titles_whose_source_already_reaches_the_byte_limit() {
    let root = tempfile::tempdir().unwrap();
    let names = Names::open(root.path()).await;
    names.set_name(SOURCE, &"\u{1f600}".repeat(1024)).await;
    names.add_chat(THIRD);

    let first = names.name_child(TARGET, SOURCE).await;
    let second = names.name_child(THIRD, SOURCE).await;

    for (title, suffix) in [(first, " (1)"), (second, " (2)")] {
        assert!(title.ends_with(suffix), "{suffix}");
        assert_eq!(title.len(), 4096);
        assert_eq!(
            title
                .strip_suffix(suffix)
                .unwrap()
                .chars()
                .filter(|character| *character != '\u{1f600}')
                .count(),
            0
        );
    }
}

#[tokio::test]
async fn suffixes_the_visible_source_title() {
    for (name, first_message, expected) in [
        (
            Some("Custom title"),
            Some("Original prompt"),
            "Custom title (1)",
        ),
        (
            None,
            Some("Original prompt\nMore context"),
            "Original prompt (1)",
        ),
        (
            Some("  Custom title\nMore context"),
            Some("Original prompt"),
            "Custom title (1)",
        ),
        (None, None, "New Session (1)"),
        (None, Some("\nMore context"), "New Session (1)"),
        (Some("Topic (1)"), None, "Topic (1) (1)"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let names = Names::open(root.path()).await;
        if let Some(name) = name {
            names.set_name(SOURCE, name).await;
        }
        if let Some(message) = first_message {
            names.set_first_message(SOURCE, message);
        }

        assert_eq!(names.name_child(TARGET, SOURCE).await, expected);
        assert_eq!(names.settings.chat_name(TARGET).as_deref(), Some(expected));
        assert_eq!(
            reopen(root.path()).await.chat_name(TARGET).as_deref(),
            Some(expected)
        );
    }
}

#[tokio::test]
async fn skips_visible_names_across_all_chats_and_reuses_gaps() {
    let root = tempfile::tempdir().unwrap();
    let names = Names::open(root.path()).await;
    names.set_name(SOURCE, "Topic").await;
    for chat in [THIRD, FOURTH, FIFTH] {
        names.add_chat(chat);
    }
    names.set_name(THIRD, "Topic (1)").await;
    names.set_first_message(FOURTH, "Topic (2)\nMore context");
    names.set_name(FIFTH, "Topic (4)").await;
    names.set_name("1000000000000006", "Topic (3)").await;

    assert_eq!(names.name_child(TARGET, SOURCE).await, "Topic (3)");
}

#[tokio::test]
async fn reuses_a_deleted_child_name_without_changing_the_source() {
    let root = tempfile::tempdir().unwrap();
    let names = Names::open(root.path()).await;
    names.set_name(SOURCE, "Topic").await;
    assert_eq!(names.name_child(TARGET, SOURCE).await, "Topic (1)");
    names.drop_chat(TARGET);
    names.settings.remove_session_name(TARGET).await.unwrap();
    names.add_chat(THIRD);

    assert_eq!(names.name_child(THIRD, SOURCE).await, "Topic (1)");
    assert_eq!(names.settings.chat_name(SOURCE).as_deref(), Some("Topic"));
}

#[tokio::test]
async fn serializes_allocation_across_different_source_chats_with_the_same_title() {
    let root = tempfile::tempdir().unwrap();
    let names = Names::open(root.path()).await;
    names.add_chat(THIRD);
    names.add_chat(FOURTH);
    names.set_name(SOURCE, "Topic").await;
    names.set_name(THIRD, "Topic").await;

    let (first, second) = tokio::join!(
        names.name_child(TARGET, SOURCE),
        names.name_child(FOURTH, THIRD)
    );

    assert_eq!(
        [first.as_str(), second.as_str()],
        ["Topic (1)", "Topic (2)"]
    );
}

#[tokio::test]
async fn reads_source_renames_and_occupied_names_after_earlier_queued_writes() {
    let root = tempfile::tempdir().unwrap();
    let names = Names::open(root.path()).await;
    names.add_chat(THIRD);
    names.set_name(SOURCE, "Original").await;

    let rename = names.settings.set_session_name(SOURCE, "Renamed");
    let occupy = names.settings.set_session_name(THIRD, "Renamed (1)");
    let child = names.name_child(TARGET, SOURCE);
    let (rename, occupy, child) = tokio::join!(rename, occupy, child);

    rename.unwrap();
    occupy.unwrap();
    assert_eq!(child, "Renamed (2)");
}
