//! `spawn_failure` against Bun 1.4.3, the runtime of the original, on the
//! launches `tests/oracles/spawn_failure.ts` makes: the oracle prints what
//! Bun reported for each case. The bare names need the PATH of the oracle's
//! layout, and a process cannot change the PATH `which` and `spawn` read for
//! another test, so this test starts a copy of itself on that PATH to make
//! the same launches. The layouts are POSIX, so this test exists only on
//! Unix.

#![cfg(unix)]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use garcon_agents_common::spawn_failure::spawn_failure;
use garcon_base::errors::{ErrorInput, has_node_error_code};
use serde::{Deserialize, Serialize};

const REPLAY_CASES: &str = "GARCON_SPAWN_FAILURE_CASES";
const REPLAY_OUTCOMES: &str = "GARCON_SPAWN_FAILURE_OUTCOMES ";

#[derive(Deserialize)]
struct Case {
    label: String,
    name: String,
    cwd: String,
    expected: Option<Reply>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Reply {
    code: Option<String>,
    message: String,
}

#[derive(Deserialize)]
struct Oracle {
    path: PathBuf,
    cases: Vec<Case>,
}

#[derive(Deserialize, Serialize)]
struct Outcome {
    label: String,
    started: bool,
    reply: Option<Reply>,
}

#[test]
fn launch_failures_match_bun() {
    if let Some(cases) = env::var_os(REPLAY_CASES) {
        replay(Path::new(&cases));
        return;
    }

    let directory = tempfile::tempdir().expect("a temporary directory");
    let oracle = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/spawn_failure.ts"
        ))
        .arg(directory.path())
        .output()
        .expect("bun runs the oracle");
    assert!(
        oracle.status.success(),
        "the oracle failed: {}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let cases = directory.path().join("cases.json");
    fs::write(&cases, &oracle.stdout).expect("the oracle's cases");
    let oracle: Oracle =
        garcon_js::json::from_slice(&oracle.stdout).expect("the oracle prints JSON");
    assert!(oracle.cases.len() >= 20, "{} cases", oracle.cases.len());

    let replay = Command::new(env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            "launch_failures_match_bun",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("PATH", &oracle.path)
        .env(REPLAY_CASES, &cases)
        .output()
        .expect("the replay runs");
    assert!(
        replay.status.success(),
        "the replay failed: {}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let stdout = String::from_utf8_lossy(&replay.stdout);
    // The harness prints the test's name before the test's first output.
    let line = stdout
        .lines()
        .find_map(|line| line.split_once(REPLAY_OUTCOMES))
        .map(|(_, outcomes)| outcomes)
        .unwrap_or_else(|| {
            panic!(
                "the replay prints no outcomes:\n{}\n{}",
                stdout,
                String::from_utf8_lossy(&replay.stderr)
            )
        });
    let outcomes: Vec<Outcome> = garcon_js::json::from_str(line.trim()).expect("outcomes");

    assert_eq!(outcomes.len(), oracle.cases.len(), "one reply per launch");
    let mismatches = oracle
        .cases
        .iter()
        .zip(outcomes)
        .filter_map(|(case, outcome)| {
            assert_eq!(outcome.label, case.label);
            let actual = if outcome.started { None } else { outcome.reply };
            let same = match (&case.expected, &actual) {
                (None, None) => true,
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            };
            (!same).then(|| {
                format!(
                    "{}: Bun reported {:?}, the port reported {}",
                    case.label,
                    case.expected,
                    if outcome.started {
                        "a started process".to_owned()
                    } else {
                        format!("{:?}", actual)
                    }
                )
            })
        })
        .collect::<Vec<_>>();
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ:\n{}",
        mismatches.len(),
        oracle.cases.len(),
        mismatches.join("\n")
    );
}

fn replay(cases: &Path) {
    let oracle: Oracle =
        garcon_js::json::from_slice(&fs::read(cases).expect("the oracle's cases")).unwrap();
    let outcomes = oracle
        .cases
        .iter()
        .map(|case| {
            let spawned = Command::new(&case.name)
                .current_dir(&case.cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match spawned {
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Outcome {
                        label: case.label.clone(),
                        started: true,
                        reply: None,
                    }
                }
                Err(error) => {
                    let error = spawn_failure(&case.name, error);
                    Outcome {
                        label: case.label.clone(),
                        started: false,
                        reply: Some(Reply {
                            code: ["ENOENT", "EACCES"]
                                .into_iter()
                                .find(|code| has_node_error_code(ErrorInput::Error(&error), code))
                                .map(str::to_owned),
                            message: error.to_string(),
                        }),
                    }
                }
            }
        })
        .collect::<Vec<_>>();
    println!(
        "{REPLAY_OUTCOMES}{}",
        serde_json::to_string(&outcomes).expect("outcomes serialize")
    );
}
