use crate::{
    deployment::Deployment,
    external_links::{LaunchGate, destination},
    platform::{SingleWebviewNavigation as Nav, single_webview_navigation},
    selection::ServerSelection,
    switcher::{Switcher, parse_background_color},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    time::{Duration, Instant},
};
use url::Url;

const SECTIONS: &[(&str, &str)] = &[
    ("deployment", "input url error"),
    ("allows", "deployment url allow"),
    (
        "navigation",
        "deployment url frame redirect method gesture action",
    ),
    ("external", "deployment source target limitOffset open"),
    ("localNetwork", "url prompt"),
    ("launchGate", "atMs admit"),
    ("serverName", "input name error"),
    ("backgroundColor", "input rgb"),
    (
        "savedSelection",
        "json raw lastUrl recents restoreUrl fillScenes evictOldest fillOrigins select error",
    ),
];

fn message(code: &str) -> &'static str {
    match code {
        "invalid" => "Enter a valid HTTP or HTTPS server URL.",
        "incomplete" => "Enter a complete HTTP or HTTPS server URL.",
        "scheme" => "Use an HTTP or HTTPS server URL.",
        "extras" => "Use a server URL without credentials, query parameters, or a fragment.",
        "mount" => "Use an unescaped server mount path without repeated slashes.",
        "name" => "Use a server name of at most 120 characters without control characters.",
        "settings" => "Saved server settings are invalid.",
        "origins" => {
            "The server-origin limit has been reached. Clear the app's data before adding another origin."
        }
        "conflict" => {
            "This origin was used with another mount: https://example.test/. Use that base URL or a different hostname to keep credentials and drafts separate."
        }
        _ => panic!("unknown error code {code}"),
    }
}

fn check_limits(l: &Value) {
    assert_eq!(
        l,
        &json!({"origins":32,"scenes":32,"nameCharacters":120,"externalUrlBytes":8192,"launchGateMs":1000,"pointerRects":64,"suppressMenuMs":1000})
    );
    let selection = include_str!("selection.rs");
    assert!(selection.contains(&format!("name.chars().count() > {}", l["nameCharacters"])));
    let input = include_str!("ios_webview/input.rs");
    assert!(input.contains(&format!(".take({})", l["pointerRects"])));
    assert!(input.contains(&format!("duration_ms.clamp(1, {})", l["suppressMenuMs"])));
    let mut gate = LaunchGate::default();
    let start = Instant::now();
    let interval = Duration::from_millis(l["launchGateMs"].as_u64().unwrap());
    assert!(gate.admit(start));
    assert!(!gate.admit(start + interval - Duration::from_millis(1)));
    assert!(gate.admit(start + interval));
}

fn settings(section: &str, c: &Value, l: &Value) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!(
        "garcon-vectors-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("servers.json");
    let result = (|| {
        let data = &c["json"];
        let bytes = if section == "serverName" {
            json!({"mounts":{}}).to_string()
        } else {
            c["raw"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| data.to_string())
        };
        fs::write(&path, bytes).unwrap();
        let mut selection = ServerSelection::load(path.clone())?;
        let d = Deployment::parse("https://example.test/").unwrap();
        if c["fillOrigins"] == true {
            for i in 0..l["origins"].as_u64().unwrap() {
                let server = Deployment::parse(&format!("https://server{i}.test/")).unwrap();
                selection.select_named(&server, None).unwrap();
            }
        }
        if section == "serverName" {
            let name = selection.select_named(&d, Some(c["input"].as_str().unwrap().into()))?;
            assert_eq!(json!(name), c["name"]);
        }
        if let Some(url) = c["select"].as_str() {
            selection.select_named(&Deployment::parse(url).unwrap(), None)?;
        }
        if c.get("lastUrl").is_some() {
            assert_eq!(json!(selection.last_url()), c["lastUrl"]);
        }
        if c.get("recents").is_some() {
            assert_eq!(json!(selection.recents()), c["recents"]);
        }
        if c["fillScenes"] == true {
            let count = l["scenes"].as_u64().unwrap();
            for i in 0..=count {
                selection.save_scene(&i.to_string(), &d, d.url(), None)?;
            }
            assert_eq!(selection.saved_scene("0").is_none(), c["evictOldest"]);
            for i in 1..=count {
                assert!(selection.saved_scene(&i.to_string()).is_some());
            }
        }
        if let Some(expected) = c["restoreUrl"].as_str() {
            let id = data["scenes"][0]["id"].as_str().unwrap();
            let mut host = Switcher::new(Ok(selection));
            host.register_ios_window("main", Some(id.into()));
            let (_, url, _) = host.begin_ios_restore("main", id, None).unwrap();
            assert_eq!(url.as_str(), expected);
        }
        Ok(())
    })();
    fs::remove_dir_all(dir).unwrap();
    result
}

fn run_case(section: &str, c: &Value, l: &Value) -> Result<(), String> {
    let text = |key: &str| c[key].as_str().unwrap();
    let deployment = || Deployment::parse(text("deployment")).unwrap();
    let url = || Url::parse(text("url")).unwrap();
    match section {
        "deployment" => assert_eq!(
            Deployment::parse(text("input"))?.url().as_str(),
            text("url")
        ),
        "allows" => assert_eq!(deployment().allows(&url()), c["allow"]),
        "navigation" => {
            let active = c["deployment"].as_str().map(|_| deployment());
            let action =
                match single_webview_navigation(active.as_ref(), false, false, &url(), None) {
                    Nav::Allow => "allow",
                    Nav::Deny => "deny",
                    Nav::Ready => "ready",
                    Nav::ReturnToChooser => "chooser",
                    Nav::Reload => "reload",
                    Nav::PromptExternal => "prompt",
                };
            assert_eq!(action, text("action"));
        }
        "external" => {
            let mut target = text("target").to_owned();
            if let Some(offset) = c["limitOffset"].as_u64() {
                let size = (l["externalUrlBytes"].as_u64().unwrap() + offset) as usize;
                target.push_str(&"x".repeat(size - target.len()));
            }
            assert_eq!(
                destination(&deployment(), text("source"), &target).is_some(),
                c["open"]
            );
        }
        "launchGate" => {
            let start = Instant::now();
            let mut gate = LaunchGate::default();
            let actual: Vec<_> = c["atMs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| gate.admit(start + Duration::from_millis(t.as_u64().unwrap())))
                .collect();
            assert_eq!(json!(actual), c["admit"]);
        }
        "backgroundColor" => assert_eq!(json!(parse_background_color(text("input"))), c["rgb"]),
        "serverName" | "savedSelection" => settings(section, c, l)?,
        _ => unreachable!(),
    }
    Ok(())
}

fn applies(section: &str, keys: &str, c: &Value) -> bool {
    for key in c.as_object().unwrap().keys() {
        assert!(
            matches!(key.as_str(), "id" | "only" | "reason")
                || keys.split_whitespace().any(|k| k == key),
            "unknown key {key}"
        );
    }
    if let Some(only) = c.get("only") {
        assert!(!c["reason"].as_str().unwrap().trim().is_empty());
        let platforms = only.as_array().unwrap();
        assert!(
            !platforms.is_empty()
                && platforms
                    .iter()
                    .all(|p| matches!(p.as_str(), Some("rust" | "swift" | "kotlin")))
        );
        if !platforms.iter().any(|p| p == "rust") {
            return false;
        }
    }
    section != "localNetwork"
        && (section != "navigation"
            || (c["method"].as_str().unwrap_or("GET") == "GET"
                && !c["redirect"].as_bool().unwrap_or(false)
                && c["gesture"].as_bool().unwrap_or(true)
                && c["frame"].as_str().unwrap_or("main") == "main"))
}

#[test]
fn shared_policy_vectors() {
    let vectors: Value =
        serde_json::from_str(include_str!("../../shared/policy/policy-vectors.json")).unwrap();
    assert_eq!(vectors["schema"], 1);
    for key in vectors.as_object().unwrap().keys() {
        assert!(
            matches!(key.as_str(), "schema" | "limits") || SECTIONS.iter().any(|(s, _)| *s == key),
            "unknown section {key}"
        );
    }
    let limits = &vectors["limits"];
    check_limits(limits);
    let mut failures = Vec::new();
    for &(section, keys) in SECTIONS {
        let mut ids = HashSet::new();
        let mut count = 0;
        for c in vectors[section].as_array().unwrap() {
            let id = c["id"].as_str().unwrap();
            if id.is_empty() || !ids.insert(id) {
                failures.push(format!("{section}/{id}: missing or duplicate id"));
            }
            match std::panic::catch_unwind(|| {
                if !applies(section, keys, c) {
                    return false;
                }
                let expected = c["error"].as_str().map(message);
                let result = run_case(section, c, limits);
                assert_eq!(result.err().as_deref(), expected);
                true
            }) {
                Ok(true) => count += 1,
                Ok(false) => {}
                Err(err) => failures.push(format!(
                    "{section}/{id}: {}",
                    err.downcast_ref::<String>()
                        .map(String::as_str)
                        .or_else(|| err.downcast_ref::<&str>().copied())
                        .unwrap_or("failure")
                )),
            }
        }
        println!("{section}: {count} Rust cases");
        if section != "localNetwork" && count == 0 {
            failures.push(format!("{section}: no cases ran"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
