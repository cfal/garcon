use std::{collections::HashMap, fs, os::unix::fs::PermissionsExt};

use garcon_contract::chat_types::ChatMessage;
use garcon_js::json;
use rusqlite::Connection;
use serde::Deserialize;
use tokio::task::LocalSet;

use super::with_fixture;

#[derive(Deserialize)]
struct Turn {
    model: String,
    prompt: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Header {
    version: i64,
    id: String,
    chat_id: String,
}

#[derive(Debug, Deserialize)]
struct Row {
    seq: i64,
    command_id: String,
    message: String,
    execution: Option<String>,
}

#[derive(Deserialize)]
struct Recording {
    schema: Vec<String>,
    headers: Vec<Header>,
    rows: Vec<Row>,
}

#[tokio::test]
async fn stores_the_original_bytes_for_shell_command_and_note_records() {
    LocalSet::new()
        .run_until(with_fixture(|f| async move {
            let turns: Vec<Turn> =
                json::from_str(include_str!("../../tests/inputs/native-store-session.json"))
                    .unwrap();
            let expected: Recording =
                json::from_str(include_str!("../../tests/cases/native-store/session.json"))
                    .unwrap();
            let bin = f.root.join("bin");
            fs::create_dir(&bin).unwrap();
            let bash = bin.join("bash");
            fs::write(
                &bash,
                include_bytes!("../../tests/fixtures/native-store-bash.sh"),
            )
            .unwrap();
            fs::set_permissions(bash, fs::Permissions::from_mode(0o700)).unwrap();
            *f.host.environment.borrow_mut() = Some(bin.to_str().unwrap().to_owned());
            for (index, turn) in turns.into_iter().enumerate() {
                let run = index + 1;
                let run_id = format!("run-{run}");
                let mut context = f.request.context.clone();
                context.model = turn.model;
                context.run_id.clone_from(&run_id);
                context.submission.as_mut().unwrap().client_message_id =
                    Some(format!("input-{run}"));
                if index == 0 {
                    let mut request = f.request.clone();
                    request.context = context;
                    request.prompt = turn.prompt;
                    f.integration.execution.start(request, None).await.unwrap();
                } else {
                    let mut request = f.resume(&run_id, &turn.prompt);
                    request.context = context;
                    f.integration.execution.resume(request, None).await.unwrap();
                }
                f.terminal(&run_id).await;
            }

            let (session_id, _) = f.session(None);
            let db = Connection::open(
                f.root
                    .join("sessions-v1")
                    .join(format!("{session_id}.sqlite")),
            )
            .unwrap();
            let schema = db
                .prepare("SELECT sql FROM sqlite_schema WHERE type = 'table' ORDER BY rowid")
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(schema, expected.schema);
            let headers = db
                .prepare("SELECT * FROM session")
                .unwrap()
                .query_map([], |row| {
                    let id: String = row.get(1)?;
                    Ok(Header {
                        version: row.get(0)?,
                        id: if id == session_id {
                            "{{session}}".to_owned()
                        } else {
                            id
                        },
                        chat_id: row.get(2)?,
                    })
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(headers, expected.headers);

            let rows = db
                .prepare("SELECT seq, command_id, message, execution FROM records ORDER BY seq")
                .unwrap()
                .query_map([], |row| {
                    Ok(Row {
                        seq: row.get(0)?,
                        command_id: row.get(1)?,
                        message: row.get(2)?,
                        execution: row.get(3)?,
                    })
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(rows.len(), expected.rows.len());
            let root = serde_json::to_string(&f.root).unwrap();
            let canonical_root = serde_json::to_string(&f.root.canonicalize().unwrap()).unwrap();
            let normalize_root = |text: &str| {
                text.replace(canonical_root.trim_matches('"'), "{{project}}")
                    .replace(root.trim_matches('"'), "{{project}}")
            };
            let mut ids = HashMap::new();
            for (actual, expected) in rows.into_iter().zip(expected.rows) {
                assert_eq!(actual.seq, expected.seq);
                let next = ids.len() + 1;
                let command = ids
                    .entry(actual.command_id.clone())
                    .or_insert_with(|| format!("{{{{command{next}}}}}"));
                assert_eq!(command, &expected.command_id);
                let parsed: serde_json::Value = json::from_str(&actual.message).unwrap();
                let mut message =
                    normalize_root(&actual.message).replace(&actual.command_id, command);
                if parsed["type"] != "user-message" {
                    let quoted = serde_json::to_string(&parsed["timestamp"]).unwrap();
                    message = message.replacen(&quoted, "\"{{timestamp}}\"", 1);
                }
                assert_stored_text(&message, &expected.message, actual.seq);
                assert_eq!(
                    actual.execution.as_deref().map(normalize_root),
                    expected.execution,
                    "execution receipt at row {}",
                    actual.seq
                );
            }

            let results = f
                .live()
                .into_iter()
                .filter_map(|row| match row {
                    ChatMessage::CommandResult(result) => {
                        Some(serde_json::to_string(&result).unwrap())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(results.len(), 4);
            for result in results {
                assert!(result.find("\"capture\"").unwrap() < result.find("\"cwd\"").unwrap());
            }
            f
        }))
        .await;
}

fn assert_stored_text(actual: &str, expected: &str, seq: i64) {
    if actual == expected {
        return;
    }
    let first = actual
        .bytes()
        .zip(expected.bytes())
        .position(|(actual, expected)| actual != expected)
        .unwrap_or(actual.len().min(expected.len()));
    let preview = |text: &str| {
        String::from_utf8_lossy(&text.as_bytes()[first..(first + 80).min(text.len())]).into_owned()
    };
    panic!(
        "raw message at row {seq}, byte {first}: expected {:?}, got {:?}",
        preview(expected),
        preview(actual)
    );
}
