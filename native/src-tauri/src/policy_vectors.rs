use crate::{
    deployment::Deployment,
    external_links::{LAUNCH_GATE_MS, LaunchGate, MAX_EXTERNAL_URL_BYTES, destination},
    selection::{MAX_NAME_CHARACTERS, MAX_ORIGINS, ServerSelection},
    test_support::Scratch,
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
    assert_eq!(l.as_object().unwrap().len(), 7);
    for key in ["scenes", "pointerRects", "suppressMenuMs"] {
        assert!(l[key].is_u64());
    }
    assert_eq!(l["origins"], MAX_ORIGINS);
    assert_eq!(l["nameCharacters"], MAX_NAME_CHARACTERS);
    assert_eq!(l["externalUrlBytes"], MAX_EXTERNAL_URL_BYTES);
    assert_eq!(l["launchGateMs"], LAUNCH_GATE_MS);
}

fn settings(section: &str, c: &Value, l: &Value) -> Result<(), String> {
    let scratch = Scratch::new();
    let path = scratch.join("servers.json");
    let bytes = if section == "serverName" {
        json!({"mounts":{}}).to_string()
    } else {
        c["raw"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| c["json"].to_string())
    };
    fs::write(&path, bytes).unwrap();
    let mut selection = ServerSelection::load(path)?;
    if c["fillOrigins"] == true {
        for i in 0..l["origins"].as_u64().unwrap() {
            let server = Deployment::parse(&format!("https://server{i}.test/")).unwrap();
            selection.select_named(&server, None).unwrap();
        }
    }
    if section == "serverName" {
        let name = selection.select_named(
            &Deployment::parse("https://example.test/").unwrap(),
            Some(c["input"].as_str().unwrap().into()),
        )?;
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
    Ok(())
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
        "serverName" | "savedSelection" => settings(section, c, l)?,
        _ => unreachable!(),
    }
    Ok(())
}

fn validate(section: &str, c: &Value) {
    let string = |key: &str| assert!(c[key].is_string(), "{key} must be a string");
    let boolean = |key: &str| assert!(c[key].is_boolean(), "{key} must be a boolean");
    let nullable = |key: &str| assert!(c.get(key).is_some_and(|v| v.is_null() || v.is_string()));
    if c.get("error").is_some() {
        message(c["error"].as_str().unwrap());
    }
    if c.get("reason").is_some() {
        string("reason");
    }
    match section {
        "deployment" | "serverName" => {
            string("input");
            let key = if section == "deployment" {
                "url"
            } else {
                "name"
            };
            assert_ne!(c.get(key).is_some(), c.get("error").is_some());
            if c.get(key).is_some() {
                if key == "name" {
                    nullable(key);
                } else {
                    string(key);
                }
            }
        }
        "allows" => {
            string("deployment");
            string("url");
            boolean("allow");
        }
        "navigation" => {
            nullable("deployment");
            string("url");
            assert!(matches!(
                c["action"].as_str(),
                Some("allow" | "chooser" | "reload" | "ready" | "prompt" | "deny")
            ));
            if let Some(frame) = c.get("frame") {
                assert!(matches!(frame.as_str(), Some("main" | "subframe")));
            }
            if let Some(method) = c.get("method") {
                assert!(!method.as_str().unwrap().trim().is_empty());
            }
            for key in ["redirect", "gesture"] {
                if c.get(key).is_some() {
                    boolean(key);
                }
            }
        }
        "external" => {
            string("deployment");
            string("source");
            string("target");
            boolean("open");
            assert!(c.get("limitOffset").is_none_or(Value::is_u64));
        }
        "localNetwork" => {
            string("url");
            boolean("prompt");
        }
        "launchGate" => {
            let times = c["atMs"].as_array().unwrap();
            let expected = c["admit"].as_array().unwrap();
            assert_eq!(times.len(), expected.len());
            assert!(
                !times.is_empty()
                    && times.iter().all(Value::is_u64)
                    && expected.iter().all(Value::is_boolean)
            );
        }
        "backgroundColor" => {
            string("input");
            let rgb = c.get("rgb").unwrap();
            assert!(
                rgb.is_null()
                    || rgb.as_array().is_some_and(|bytes| bytes.len() == 3
                        && bytes.iter().all(|b| b.as_u64().is_some_and(|n| n <= 255)))
            );
        }
        "savedSelection" => {
            assert_ne!(c.get("json").is_some(), c.get("raw").is_some());
            assert!(c.get("json").is_none_or(Value::is_object));
            for key in ["raw", "select", "restoreUrl"] {
                if c.get(key).is_some() {
                    string(key);
                }
            }
            for key in ["fillScenes", "evictOldest", "fillOrigins"] {
                if c.get(key).is_some() {
                    boolean(key);
                }
            }
            if c["json"].get("scenes").is_some()
                || ["restoreUrl", "fillScenes", "evictOldest"]
                    .iter()
                    .any(|key| c.get(*key).is_some())
            {
                assert_eq!(c["only"], json!(["swift"]));
            }
            assert_eq!(c["fillScenes"] == true, c.get("evictOldest").is_some());
            if c.get("lastUrl").is_some() {
                nullable("lastUrl");
            }
            if let Some(recents) = c.get("recents") {
                assert!(recents.as_array().unwrap().iter().all(Value::is_string));
            }
            assert_ne!(
                c.get("error").is_some(),
                ["lastUrl", "recents", "restoreUrl", "evictOldest"]
                    .iter()
                    .any(|k| c.get(*k).is_some())
            );
        }
        _ => unreachable!(),
    }
}

fn applies(section: &str, keys: &str, c: &Value) -> bool {
    for key in c.as_object().unwrap().keys() {
        assert!(
            matches!(key.as_str(), "id" | "only" | "reason")
                || keys.split_whitespace().any(|k| k == key),
            "unknown key {key}"
        );
    }
    validate(section, c);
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
    rust_section(section)
}

fn rust_section(section: &str) -> bool {
    !matches!(section, "navigation" | "backgroundColor" | "localNetwork")
}

fn fixtures() -> Value {
    serde_json::from_str(include_str!("../../shared/policy/policy-vectors.json")).unwrap()
}

#[test]
fn shared_policy_vectors() {
    verify_vectors(&fixtures()).unwrap();
}

fn verify_vectors(vectors: &Value) -> Result<(), String> {
    if vectors["schema"] != 1 {
        return Err("invalid schema".into());
    }
    for key in vectors.as_object().ok_or("invalid root")?.keys() {
        if !matches!(key.as_str(), "schema" | "limits") && !SECTIONS.iter().any(|(s, _)| *s == key)
        {
            return Err(format!("unknown section {key}"));
        }
    }
    let limits = &vectors["limits"];
    std::panic::catch_unwind(|| check_limits(limits)).map_err(|_| "invalid limits")?;
    let mut failures = Vec::new();
    for &(section, keys) in SECTIONS {
        let mut ids = HashSet::new();
        let mut count = 0;
        for c in vectors[section]
            .as_array()
            .ok_or_else(|| format!("invalid {section}"))?
        {
            let id = c["id"].as_str().ok_or("missing id")?;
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
        if rust_section(section) && count == 0 {
            failures.push(format!("{section}: no cases ran"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

fn row<'a>(vectors: &'a mut Value, section: &str, id: &str) -> &'a mut Value {
    vectors[section]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|case| case["id"].as_str() == Some(id))
        .expect("expected policy vector id")
}

#[test]
fn rejects_wrong_expectations() {
    let mut vectors = fixtures();
    let wrong_gate = json!([false, false, true]);
    let mutations = [
        ("deployment", "default-port", "url", json!("wrong")),
        ("allows", "sibling-prefix", "allow", json!(true)),
        ("external", "docs", "open", json!(false)),
        ("launchGate", "one-per-second", "admit", wrong_gate),
        ("serverName", "trim", "name", json!("wrong")),
        ("savedSelection", "desktop-0.5.2", "lastUrl", json!("wrong")),
    ];
    for (section, id, key, wrong) in &mutations {
        let case = row(&mut vectors, section, id);
        assert_ne!(&case[key], wrong);
        case[key] = wrong.clone();
    }
    let failures = verify_vectors(&vectors).unwrap_err();
    for (section, id, _, _) in mutations {
        assert!(failures.contains(&format!("{section}/{id}:")), "{failures}");
    }
}

fn reject(original: &Value, label: &str, mutate: impl FnOnce(&mut Value)) {
    let mut vectors = original.clone();
    mutate(&mut vectors);
    let error = verify_vectors(&vectors).unwrap_err();
    assert!(error.contains(label), "{label}: {error}");
}

#[test]
fn rejects_malformed_vectors() {
    let original = fixtures();
    for (section, id, key, value) in [
        ("navigation", "chooser", "frame", json!("maim")),
        ("navigation", "chooser", "gesture", json!("yes")),
        ("navigation", "chooser", "action", json!("bogus")),
        ("savedSelection", "unknown-key", "recents", json!([])),
        ("savedSelection", "desktop-0.5.2", "restoreUrl", Value::Null),
        (
            "savedSelection",
            "desktop-0.5.2",
            "restoreUrl",
            json!("unused"),
        ),
        ("localNetwork", "10.0.0.1", "unknown", json!(true)),
        ("external", "docs", "only", json!(["swift"])),
    ] {
        let label = format!("{section}/{id}:");
        reject(&original, &label, |v| row(v, section, id)[key] = value);
    }
    reject(&original, "savedSelection/unknown-key", |v| {
        row(v, "savedSelection", "unknown-key")["json"]["scenes"] = json!([])
    });
    reject(&original, "backgroundColor/short-hex", |v| {
        row(v, "backgroundColor", "short-hex")
            .as_object_mut()
            .unwrap()
            .remove("rgb");
    });
    reject(&original, "unknown section", |v| v["unknown"] = json!([]));
    reject(&original, "allows/sibling-prefix", |v| {
        row(v, "allows", "bare")["id"] = json!("sibling-prefix")
    });
}
