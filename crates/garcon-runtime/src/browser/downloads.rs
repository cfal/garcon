use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use garcon_contract::browser::{BrowserDownload, BrowserDownloadState, BrowserSitePermissionKind};
use serde_json::{Value, json};
use tokio::task::spawn_local;

use super::runtime::{BrowserRuntime, denies};
use super::tab::Tab;

const MAX_FILE_NAME_CHARS: usize = 200;
const MAX_NAME_ATTEMPTS: usize = 1000;

pub(super) struct PendingDownload {
    pub tab_id: String,
    pub record: BrowserDownload,
}

pub(super) fn staging_dir(base: &Path, generation: u64) -> PathBuf {
    base.join(format!("downloads-{generation}"))
}

fn tab_dir(base: &Path, tab_id: &str) -> PathBuf {
    base.join("tab-downloads").join(tab_id)
}

pub(super) fn will_begin(runtime: &BrowserRuntime, params: &Value) {
    let (Some(frame_id), Some(guid)) = (params["frameId"].as_str(), params["guid"].as_str()) else {
        return;
    };
    let tab = runtime
        .tabs()
        .into_iter()
        .find(|tab| tab.frame_origin(frame_id).is_some());
    let Some(tab) = tab else {
        cancel(runtime, guid);
        return;
    };
    let url = params["url"].as_str().unwrap_or_default();
    let mut record = BrowserDownload {
        id: guid.to_owned(),
        file_name: sanitize_file_name(params["suggestedFilename"].as_str().unwrap_or_default()),
        url: super::runtime::published_url(url),
        state: BrowserDownloadState::InProgress,
        path: None,
    };
    if agent_may_not_download(&tab, frame_id, url) {
        cancel(runtime, guid);
        record.state = BrowserDownloadState::Denied;
    } else {
        runtime.0.downloads.borrow_mut().insert(
            guid.to_owned(),
            PendingDownload {
                tab_id: tab.id.clone(),
                record: record.clone(),
            },
        );
    }
    if tab.record_download(record) {
        runtime.emit_tab(&tab);
    }
}

fn agent_may_not_download(tab: &Tab, frame_id: &str, download_url: &str) -> bool {
    let policy = tab.agent_policy.borrow();
    let Some(policy) = policy.as_ref() else {
        return false;
    };
    let Some(initiator) = tab.frame_origin(frame_id) else {
        return true;
    };
    let top = tab.frame_origin(&tab.target_id).unwrap_or_default();
    [top.as_str(), initiator.as_str(), download_url]
        .into_iter()
        .any(|url| {
            denies(policy, url, BrowserSitePermissionKind::Downloads)
                || denies(policy, url, BrowserSitePermissionKind::Access)
        })
}

pub(super) fn progress(runtime: &BrowserRuntime, params: &Value) {
    let Some(guid) = params["guid"].as_str() else {
        return;
    };
    let state = params["state"].as_str();
    if !matches!(state, Some("completed" | "canceled")) {
        return;
    }
    let Some(browser) = runtime.browser() else {
        return;
    };
    let source = staging_dir(&runtime.0.base_dir, browser.generation).join(guid);
    let pending = runtime.0.downloads.borrow_mut().remove(guid);
    let tab = pending.as_ref().and_then(|pending| {
        runtime
            .tabs()
            .into_iter()
            .find(|tab| tab.id == pending.tab_id)
    });
    let (Some(pending), Some(tab)) = (pending, tab) else {
        remove_file_later(source);
        return;
    };
    let mut record = pending.record;
    if state == Some("canceled") {
        remove_file_later(source);
        record.state = BrowserDownloadState::Canceled;
        if tab.record_download(record) {
            runtime.emit_tab(&tab);
        }
        return;
    }
    let directory = tab_dir(&runtime.0.base_dir, &tab.id);
    let runtime = runtime.clone();
    spawn_local(async move { publish(runtime, tab, record, source, directory).await });
}

async fn publish(
    runtime: BrowserRuntime,
    tab: Rc<Tab>,
    mut record: BrowserDownload,
    source: PathBuf,
    directory: PathBuf,
) {
    let _serialized = tab.downloads_lock.lock().await;
    if tab.closed.get() {
        remove_file_later(source);
        return;
    }
    let file_name = record.file_name.clone();
    let target_directory = directory.clone();
    let moved =
        tokio::task::spawn_blocking(move || move_into(&source, &target_directory, &file_name))
            .await;
    match moved {
        Ok(Ok(path)) => {
            record.state = BrowserDownloadState::Completed;
            record.path = Some(path.to_string_lossy().into_owned());
        }
        _ => record.state = BrowserDownloadState::Canceled,
    }
    if tab.closed.get() {
        remove_dir_later(directory);
        return;
    }
    if tab.record_download(record) {
        runtime.emit_tab(&tab);
    }
}

pub(super) fn forget_tab(runtime: &BrowserRuntime, tab_id: &str) {
    let abandoned: Vec<String> = runtime
        .0
        .downloads
        .borrow()
        .iter()
        .filter(|(_, pending)| pending.tab_id == tab_id)
        .map(|(guid, _)| guid.clone())
        .collect();
    for guid in abandoned {
        runtime.0.downloads.borrow_mut().remove(&guid);
        cancel(runtime, &guid);
    }
    remove_dir_later(tab_dir(&runtime.0.base_dir, tab_id));
}

fn cancel(runtime: &BrowserRuntime, guid: &str) {
    if let Some(browser) = runtime.browser() {
        browser
            .connection
            .notify(None, "Browser.cancelDownload", json!({"guid": guid}));
    }
}

fn remove_file_later(path: PathBuf) {
    drop(tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_file(path);
    }));
}

fn remove_dir_later(path: PathBuf) {
    drop(tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_dir_all(path);
    }));
}

fn move_into(source: &Path, directory: &Path, file_name: &str) -> std::io::Result<PathBuf> {
    let target = std::fs::create_dir_all(directory)
        .and_then(|()| reserve_path(directory, file_name))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(source);
        })?;
    std::fs::rename(source, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(source);
        let _ = std::fs::remove_file(&target);
    })?;
    Ok(target)
}

fn reserve_path(directory: &Path, file_name: &str) -> std::io::Result<PathBuf> {
    let (stem, extension) = match file_name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (file_name, String::new()),
    };
    for attempt in 0..MAX_NAME_ATTEMPTS {
        let candidate = if attempt == 0 {
            directory.join(file_name)
        } else {
            directory.join(format!("{stem} ({attempt}){extension}"))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("no free download file name"))
}

pub(super) fn sanitize_file_name(suggested: &str) -> String {
    let cleaned: String = suggested
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(MAX_FILE_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "download".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_moves_clean_staging_and_reservations() {
        let root = tempfile::tempdir().expect("root");
        let source = root.path().join("staged");
        std::fs::write(&source, b"data").expect("stage");
        let blocked = root.path().join("blocked");
        std::fs::write(&blocked, b"file").expect("block");
        assert!(move_into(&source, &blocked, "test").is_err());
        assert!(!source.exists());
        assert!(move_into(&source, root.path(), "test").is_err());
        assert!(!root.path().join("test").exists());
    }

    #[test]
    fn file_names_cannot_escape_or_hide() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize_file_name("..."), "download");
        assert_eq!(sanitize_file_name(" report.csv "), "report.csv");
        assert_eq!(sanitize_file_name("a\u{0}b"), "a_b");
        assert_eq!(
            sanitize_file_name(&"x".repeat(500)).chars().count(),
            MAX_FILE_NAME_CHARS
        );
    }

    #[test]
    fn repeated_names_reserve_distinct_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        std::fs::write(directory.path().join("report.csv"), b"1").expect("write");
        let first = reserve_path(directory.path(), "report.csv").expect("reserve");
        let second = reserve_path(directory.path(), "report.csv").expect("reserve");
        assert_eq!(first, directory.path().join("report (1).csv"));
        assert_eq!(second, directory.path().join("report (2).csv"));
        assert_eq!(
            reserve_path(directory.path(), "fresh.txt").expect("reserve"),
            directory.path().join("fresh.txt")
        );
    }

    #[test]
    fn moving_two_equal_names_keeps_both_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("staging");
        std::fs::create_dir_all(&staging).expect("staging");
        let target = directory.path().join("tab");
        for (guid, body) in [("a", "first"), ("b", "second")] {
            std::fs::write(staging.join(guid), body).expect("write");
        }
        let first = move_into(&staging.join("a"), &target, "report.txt").expect("move");
        let second = move_into(&staging.join("b"), &target, "report.txt").expect("move");
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(first).expect("read"), "first");
        assert_eq!(std::fs::read_to_string(second).expect("read"), "second");
    }
}
