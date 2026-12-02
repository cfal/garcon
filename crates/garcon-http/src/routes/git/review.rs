use std::{sync::LazyLock, time::Instant};

use bytes::Bytes;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::{
    git::{GIT_DIFF_LIMITS, GIT_REVIEW_DOCUMENT_LIMITS, GitMethod},
    git_diagnostics::{GitOperationDiagnostics, GitReviewRoutePhase, GitReviewRoutePhaseName},
    git_request_validation::is_git_document_ref,
};
use garcon_js::{Number, json::is_truthy};
use http::{Response, header::CONTENT_TYPE};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::http_route_types::RouteResult;

use super::request_fields::{GitInputError, number_in_range};

mod route_trace;
pub(super) use route_trace::GitRouteTrace;
use route_trace::TraceTimings;

pub(super) fn request_fields(
    method: GitMethod,
    fields: &Map<String, Value>,
    put: &mut impl FnMut(&str, Value),
) -> Result<(), GitInputError> {
    use GitInputError::{Message, Validation};
    use GitMethod::*;

    let field = |key| fields.get(key).unwrap_or(&Value::Null);
    let text = |key| nonempty(field(key));
    let limit = |key, default, min, max| number_in_range(field(key), default, min, max);
    let context_max = GIT_DIFF_LIMITS.max_context_lines as u32;
    let body_max = GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files as u32;
    let context = || limit("context", 5, 0, context_max);
    let body_candidates = || limit("bodyCandidateCount", 8, 1, body_max);
    match method {
        GetHistoryCommits => {
            let (Some(limit), Some(offset)) =
                (limit("limit", 50, 1, 200), limit("offset", 0, 0, 100_000))
            else {
                return Err(Validation("Invalid history pagination parameters."));
            };
            put("ref", json!(text("ref").unwrap_or("HEAD")));
            put("limit", json!(limit));
            put("offset", json!(offset));
        }
        GetCommitSnapshot => {
            let commit = text("commit").ok_or(Validation(
                "Missing required parameters: project and commit.",
            ))?;
            let (Some(context), Some(candidates)) = (context(), body_candidates()) else {
                return Err(Validation("Invalid commit snapshot parameters."));
            };
            put("commit", json!(commit));
            put("parent", json!(text("parent")));
            put("context", json!(context));
            put("bodyCandidateCount", json!(candidates));
        }
        GetWorkbenchSnapshot => {
            let mode = text("mode")
                .filter(|mode| matches!(*mode, "working" | "staged"))
                .ok_or(Validation(
                    "Invalid mode. Expected one of: working, staged.",
                ))?;
            let context = context().ok_or_else(|| {
                Message(format!(
                    "Invalid context. Expected an integer between 0 and {context_max}."
                ))
            })?;
            let candidates = body_candidates().ok_or(Validation("Invalid bodyCandidateCount."))?;
            put("mode", json!(mode));
            put("context", json!(context));
            put("selectedFile", json!(text("selectedFile")));
            put("bodyCandidateCount", json!(candidates));
        }
        GetReviewDocumentFileBodies => {
            let purpose =
                text("purpose").filter(|purpose| matches!(*purpose, "visible" | "prefetch"));
            let files = field("files").as_array().filter(|files| {
                !files.is_empty() && files.iter().all(|file| nonempty(file).is_some())
            });
            let (Some(purpose), Some(files), true) =
                (purpose, files, is_git_document_ref(field("document")))
            else {
                return Err(Validation(
                    "Missing or invalid parameters: project, document, files, and purpose.",
                ));
            };
            if files.len() > body_max as usize {
                return Err(Message(format!("Too many files. Maximum is {body_max}.")));
            }
            put("document", field("document").clone());
            put("files", json!(files));
            put("purpose", json!(purpose));
        }
        StageSelection | StageHunk => {
            let selection = method == StageSelection;
            let index_field = if selection { "selection" } else { "hunkIndex" };
            if text("file").is_none()
                || !is_truthy(field("mode"))
                || if selection {
                    !is_truthy(field(index_field))
                } else {
                    !fields.contains_key(index_field)
                }
            {
                return Err(Validation(if selection {
                    "Missing required parameters: project, file, mode, and selection.lineIndices."
                } else {
                    "Missing required parameters: project, file, mode, and hunkIndex."
                }));
            }
            let mode = text("mode")
                .filter(|mode| matches!(*mode, "stage" | "unstage"))
                .ok_or(Validation("Invalid mode. Expected one of: stage, unstage."))?;
            if selection {
                let indices = field("selection")
                    .get("lineIndices")
                    .and_then(Value::as_array)
                    .and_then(|indices| {
                        indices
                            .iter()
                            .map(nonnegative_integer)
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or(Validation(
                        "selection.lineIndices must be an array of non-negative integers.",
                    ))?;
                put("selection", json!({"lineIndices": indices}));
            } else {
                let index = nonnegative_integer(field("hunkIndex"))
                    .ok_or(Validation("hunkIndex must be a non-negative integer."))?;
                put("hunkIndex", json!(index));
            }
            if !is_git_document_ref(field("document"))
                || !field("bodyFingerprint").is_string()
                || !field("patchDigest").is_string()
            {
                return Err(Validation(
                    "A current review document and patch identity are required.",
                ));
            }
            for key in ["file", "document", "bodyFingerprint", "patchDigest"] {
                put(key, field(key).clone());
            }
            put("mode", json!(mode));
            let context = field("contextLines");
            put(
                "contextLines",
                if context.is_number() {
                    nonnegative_integer(context)
                        .map_or_else(|| context.clone(), |value| json!(value))
                } else {
                    json!(5)
                },
            );
        }
        GetComparisonSnapshot => {
            let from = revision(field("from"), false);
            let to = if field("to").get("kind").and_then(Value::as_str) == Some("working-tree") {
                Some(json!({"kind": "working-tree"}))
            } else {
                revision(field("to"), false)
            };
            let mode = text("mode").filter(|mode| matches!(*mode, "direct" | "merge-base"));
            let (Some(from), Some(to), Some(mode)) = (from, to, mode) else {
                return Err(Validation(
                    "Missing or invalid comparison endpoints, project, or mode.",
                ));
            };
            if to["kind"] == "working-tree" && mode != "direct" {
                return Err(Validation("Working Tree comparisons require direct mode."));
            }
            let (Some(context), Some(candidates)) = (context(), body_candidates()) else {
                return Err(Validation("Invalid comparison snapshot parameters."));
            };
            put("from", from);
            put("to", to);
            put("mode", json!(mode));
            put("context", json!(context));
            put("bodyCandidateCount", json!(candidates));
        }
        GetComparisonFreshness => {
            let from = revision(field("from"), true);
            let to = revision(field("to"), true).or_else(|| {
                let to = field("to");
                if to.get("kind")?.as_str()? != "working-tree" { return None; }
                Some(json!({"kind": "working-tree", "fingerprint": nonempty(to.get("fingerprint")?)?}))
            });
            let (Some(from), Some(to)) = (from, to) else {
                return Err(Validation(
                    "Missing or invalid comparison freshness identities or project.",
                ));
            };
            put("from", from);
            put("to", to);
        }
        _ => return Err(Validation("Invalid Git review operation")),
    }
    Ok(())
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn nonnegative_integer(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0 && number < u64::MAX as f64).then_some(number as u64)
}

fn revision(value: &Value, require_hash: bool) -> Option<Value> {
    if value.get("kind")?.as_str()? != "revision" {
        return None;
    }
    let revision = nonempty(value.get("revision")?)?;
    if !require_hash {
        return Some(json!({"kind": "revision", "revision": revision}));
    }
    let hash = value.get("hash")?.as_str()?;
    if !(40..=64).contains(&hash.len())
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    Some(json!({"kind": "revision", "revision": revision, "hash": hash}))
}

pub(super) fn trace_response(
    result: &impl Serialize,
    diagnostics: Option<GitOperationDiagnostics>,
    started: Instant,
    trace: GitRouteTrace,
) -> RouteResult {
    static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("routes:git"));
    trace_response_with_logger(result, diagnostics, started, trace, &*LOGGER)
}

fn trace_response_with_logger(
    result: &impl Serialize,
    diagnostics: Option<GitOperationDiagnostics>,
    started: Instant,
    trace: GitRouteTrace,
    logger: &dyn Logger,
) -> RouteResult {
    let serialize = Instant::now();
    let body = serde_json::to_vec(result)?;
    let rendered = serialize.elapsed().as_secs_f64() * 1000.0;
    let duration = started.elapsed().as_secs_f64() * 1000.0;
    let git_duration = diagnostics.as_ref().map_or(0.0, |detail| {
        detail
            .commands
            .iter()
            .map(|command| command.duration_ms.0)
            .sum()
    });
    let elapsed = serialize.duration_since(started).as_secs_f64() * 1000.0;
    let mut phases = trace
        .metrics(diagnostics.as_ref())
        .map_or_else(Vec::new, |metrics| metrics.phases.clone());
    if trace.measures_summary() {
        if let Some(existing) = phases
            .iter_mut()
            .find(|phase| phase.name == GitReviewRoutePhaseName::SummaryGit)
        {
            existing.duration_ms.0 += elapsed;
        } else {
            phases.push(GitReviewRoutePhase {
                name: GitReviewRoutePhaseName::SummaryGit,
                duration_ms: Number(elapsed),
            });
        }
    }
    phases.push(GitReviewRoutePhase {
        name: GitReviewRoutePhaseName::Serialize,
        duration_ms: Number(rendered),
    });
    trace.log(
        logger,
        diagnostics.as_ref(),
        body.len(),
        TraceTimings {
            total: duration,
            git: git_duration,
        },
        &phases,
    );
    let mut timing = format!("total;dur={duration:.1}, git;dur={git_duration:.1}");
    for phase in &phases {
        let phase_name = serde_json::to_value(phase.name)?;
        if let Some(name) = phase_name.as_str() {
            timing.push_str(&format!(", {name};dur={:.1}", phase.duration_ms.0));
        }
    }
    Ok(Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .header("server-timing", timing)
        .body(Some(Bytes::from(body)))?)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, process::Command, time::Duration};

    use garcon_base::log::{LogLevel, LogMethod, Sink};
    use garcon_contract::{
        git::{
            GitCommitSnapshotResponse, GitComparisonEndpointSide, GitComparisonFreshnessResponse,
            GitComparisonSnapshotResponse, GitHistoryCommitListResponse, GitQuickSummaryResponse,
            GitReviewDocumentFileBodiesResponse, GitWorkbenchSnapshotResponse,
            GitWorkingTreeFingerprintResponse,
        },
        git_diagnostics::{GitCommandDiagnostics, GitReviewRouteMetrics},
        git_execution::{ExecutionGitResult, GitExecutorScope},
    };

    use super::*;

    #[test]
    fn reports_safe_total_git_phase_and_serialization_timings() {
        let result = json!({"status":"ready"});
        let diagnostics = GitOperationDiagnostics {
            commands: vec![GitCommandDiagnostics {
                command: "diff -- synthetic-private-path".into(),
                duration_ms: Number(4.0),
                stdout_bytes: Number(12.0),
                stderr_bytes: Number(0.0),
            }],
            metrics: GitReviewRouteMetrics {
                phases: vec![GitReviewRoutePhase {
                    name: GitReviewRoutePhaseName::Resolve,
                    duration_ms: Number(2.5),
                }],
                file_count: Some(Number(1.0)),
                row_count: Some(Number(2.0)),
                cache_hits: None,
                batch_count: None,
                bisection_count: None,
            },
        };
        let reply = trace_response(
            &result,
            Some(diagnostics),
            Instant::now(),
            GitRouteTrace::from(&GitReviewDocumentFileBodiesResponse::Ready {
                document_id: "fixture".into(),
                files: Default::default(),
                errors: Default::default(),
                deferred_files: vec![],
            }),
        )
        .unwrap();
        assert_eq!(reply.headers()[CONTENT_TYPE], "application/json");
        let timing = reply.headers()["server-timing"].to_str().unwrap();
        let expected = regex::Regex::new(r"^total;dur=[0-9]+\.[0-9], git;dur=4\.0, resolve;dur=2\.5, serialize;dur=[0-9]+\.[0-9]$").unwrap();
        assert!(expected.is_match(timing), "{timing}");
        assert_eq!(
            garcon_js::json::from_slice::<Value>(reply.body().as_ref().unwrap()).unwrap(),
            result
        );
    }

    #[derive(Default)]
    struct Logs(RefCell<Vec<(LogMethod, String)>>);

    impl Sink for Logs {
        fn write(&self, method: LogMethod, line: &str) {
            self.0.borrow_mut().push((method, line.into()));
        }
    }

    const PRIVATE_PROJECT: &str = "/private/\u{e9}-project";

    fn assert_safe_route_trace<T: Serialize>(
        result: &T,
        route: &str,
        status: &str,
        expected_phases: &[&str],
        expected_counts: &[(&str, u64)],
    ) where
        for<'a> GitRouteTrace: From<&'a T>,
    {
        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("routes:git", LogLevel::Debug, &logs);
        let diagnostics = GitOperationDiagnostics {
            commands: [
                ("status", 1.2),
                ("diff -- /private/\u{e9}-project", 4.5),
                ("rev-parse private-ref", 4.5),
            ]
            .into_iter()
            .map(|(command, duration)| GitCommandDiagnostics {
                command: command.into(),
                duration_ms: Number(duration),
                stdout_bytes: Number(0.0),
                stderr_bytes: Number(0.0),
            })
            .collect(),
            metrics: GitReviewRouteMetrics {
                phases: [
                    (GitReviewRoutePhaseName::Resolve, 2.5),
                    (GitReviewRoutePhaseName::SummaryGit, 37.0),
                    (GitReviewRoutePhaseName::DocumentRegister, 1.75),
                ]
                .into_iter()
                .map(|(name, ms)| GitReviewRoutePhase {
                    name,
                    duration_ms: Number(ms),
                })
                .collect(),
                file_count: Some(Number(999.0)),
                row_count: Some(Number(999.0)),
                cache_hits: Some(Number(2.0)),
                batch_count: Some(Number(3.0)),
                bisection_count: Some(Number(0.0)),
            },
        };
        let scoped = ExecutionGitResult {
            result,
            scope: GitExecutorScope {
                executor_id: "local".into(),
                instance_id: "fixture".into(),
            },
            diagnostics: None,
            output_truncated: None,
        };
        let mut oracle_diagnostics = diagnostics.clone();
        for (command, verb) in
            oracle_diagnostics
                .commands
                .iter_mut()
                .zip(["status", "diff", "rev-parse"])
        {
            command.command = verb.into();
        }
        let oracle = original_route_trace(route, &scoped, oracle_diagnostics);
        let trace = GitRouteTrace::from(result);
        let measured_summary = trace.measures_summary();
        let response = trace_response_with_logger(
            &scoped,
            Some(diagnostics),
            Instant::now() - Duration::from_millis(7),
            trace,
            &logger,
        )
        .unwrap();
        assert_eq!(response.status(), http::StatusCode::OK);
        let timing = response.headers()["server-timing"].to_str().unwrap();
        assert_eq!(
            oracle["body"],
            garcon_js::json::from_slice::<Value>(response.body().as_ref().unwrap()).unwrap()
        );
        let records = logs.0.borrow();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, LogMethod::Debug);
        let record = records[0]
            .1
            .strip_prefix("[routes:git] git workbench route ")
            .unwrap();
        assert!(
            !record.contains("/private/")
                && !record.contains("--")
                && !record.contains("private-ref")
        );
        let fields: Value = garcon_js::json::from_str(record).unwrap();
        assert_eq!(oracle["scope"], "[routes:git]");
        assert_eq!(oracle["label"], "git workbench route");
        assert_eq!(
            static_record(&fields, measured_summary),
            static_record(&oracle["record"], measured_summary)
        );
        let actual_timing = check_record_timing(&fields, timing);
        let original_timing =
            check_record_timing(&oracle["record"], oracle["timing"].as_str().unwrap());
        assert_eq!(actual_timing.len(), original_timing.len());
        for ((name, rust), (original_name, bun)) in actual_timing.into_iter().zip(original_timing) {
            assert_eq!(name, original_name);
            match name {
                "total" | "serialize" => {}
                "summary-git" if measured_summary => {
                    assert_eq!(bun, 44.0);
                    assert!(
                        rust >= bun,
                        "{route}: lost the executor or controller summary timing"
                    );
                }
                _ => assert_eq!(rust, bun, "{route}: {name}"),
            }
        }
        assert_eq!(fields["route"], route);
        assert_eq!(fields["status"], status);
        assert!(fields["durationMs"].is_u64());
        assert_eq!(fields["commandCount"], 3);
        assert_eq!(fields["gitDurationMs"], 10);
        assert_eq!(fields["maxGitDurationMs"], 5);
        assert_eq!(fields["slowestGitCommand"], "diff");
        assert_eq!(
            fields["responseBytes"],
            response.body().as_ref().unwrap().len()
        );
        let phases = fields["phases"].as_array().unwrap();
        assert_eq!(phases.len(), expected_phases.len());
        for (phase, expected) in phases.iter().zip(expected_phases) {
            assert_eq!(phase["name"], *expected);
            assert!(phase["durationMs"].is_u64());
            if *expected == "resolve" {
                assert_eq!(phase["durationMs"], 3);
            }
        }
        assert!(
            fields
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .eq(TRACE_FIELDS
                    .iter()
                    .copied()
                    .chain(expected_counts.iter().map(|&(key, _)| key)))
        );
        for &(key, value) in expected_counts {
            assert_eq!(fields[key], value, "{route}: {key}");
        }
    }

    fn original_route_trace(
        route: &str,
        result: &impl Serialize,
        diagnostics: GitOperationDiagnostics,
    ) -> Value {
        let output = Command::new("bun")
            .env("GARCON_LOG_LEVEL", "debug")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/git-route-trace.ts"
            ))
            .arg(route)
            .arg(
                serde_json::to_string(&json!({"result": result, "diagnostics": diagnostics}))
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{route}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        garcon_js::json::from_slice(&output.stdout).unwrap()
    }

    fn static_record(record: &Value, measured_summary: bool) -> Value {
        let mut value = record.clone();
        value["durationMs"] = Value::Null;
        for phase in value["phases"].as_array_mut().unwrap() {
            if phase["name"] == "serialize" || (measured_summary && phase["name"] == "summary-git")
            {
                phase["durationMs"] = Value::Null;
            }
        }
        value
    }

    fn check_record_timing<'a>(record: &Value, timing: &'a str) -> Vec<(&'a str, f64)> {
        let header: Vec<_> = timing
            .split(", ")
            .map(|part| {
                let (name, value) = part.split_once(";dur=").unwrap();
                (name, value.parse::<f64>().unwrap())
            })
            .collect();
        let phases = record["phases"].as_array().unwrap();
        assert_eq!(header.len(), phases.len() + 2, "{timing}: {record}");
        assert_eq!(header[0].0, "total");
        assert_eq!(header[1].0, "git");
        let rounded_together = |logged: &Value, header: f64| {
            // These are the same duration quantized independently to 1 ms and 0.1 ms.
            assert!(
                (logged.as_f64().unwrap() - header).abs() <= 0.550_001,
                "{timing}: {record}"
            );
        };
        rounded_together(&record["durationMs"], header[0].1);
        rounded_together(&record["gitDurationMs"], header[1].1);
        for ((name, duration), phase) in header[2..].iter().zip(phases) {
            assert_eq!(phase["name"], *name, "{timing}: {record}");
            rounded_together(&phase["durationMs"], *duration);
        }
        header
    }

    const TRACE_FIELDS: &[&str] = &[
        "route",
        "status",
        "durationMs",
        "commandCount",
        "gitDurationMs",
        "maxGitDurationMs",
        "slowestGitCommand",
        "responseBytes",
        "phases",
    ];

    fn summary_counts(files: u64, rows: u64) -> [(&'static str, u64); 5] {
        [
            ("fileCount", files),
            ("rowCount", rows),
            ("cacheHits", 2),
            ("batchCount", 3),
            ("bisectionCount", 0),
        ]
    }

    fn summary_file(path: &str, rows: u64) -> Value {
        json!({
            "path":path, "status":"modified", "rawStatus":"M", "category":"normal",
            "indexStatus":" ", "workTreeStatus":"M", "additions":1, "deletions":0,
            "estimatedRows":rows, "bodyState":"unloaded", "bodyFingerprint":"fixture",
            "isGenerated":false, "isBinary":false, "isTooLarge":false,
        })
    }

    #[test]
    fn emits_a_safe_route_trace_for_successful_workbench_snapshot_loads() {
        let result: GitWorkbenchSnapshotResponse = serde_json::from_value(json!({
            "status":"ready", "project":PRIVATE_PROJECT,
            "target":{"projectPath":PRIVATE_PROJECT,"repoRoot":PRIVATE_PROJECT,"worktreePath":PRIVATE_PROJECT,
                "label":"fixture", "branch":"main", "source":"chat-project"},
            "tree":{"root":[], "hasCommits":true, "statsState":"loaded"},
            "reviewSummary":{"documentId":"fixture", "project":PRIVATE_PROJECT, "mode":"working", "context":5,
                "files":[summary_file(PRIVATE_PROJECT, 7)], "limits":GIT_REVIEW_DOCUMENT_LIMITS},
            "selectedFile":null, "firstBodyCandidates":[], "snapshotId":"fixture", "workbenchFingerprint":"v1:fixture",
        })).unwrap();
        assert_safe_route_trace(
            &result,
            "workbench-snapshot",
            "ready",
            &["resolve", "summary-git", "document-register", "serialize"],
            &summary_counts(1, 7),
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_successful_workbench_fingerprint_loads() {
        let result = GitWorkingTreeFingerprintResponse::Ready {
            project: PRIVATE_PROJECT.into(),
            fingerprint_version: 1,
            fingerprint: "v1:fixture".into(),
            changed_path_count: Number(0.0),
        };
        assert_safe_route_trace(
            &result,
            "working-tree-fingerprint",
            "ready",
            &["serialize"],
            &[],
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_history_commits() {
        let result = GitHistoryCommitListResponse {
            project: PRIVATE_PROJECT.into(),
            reference: "private-ref".into(),
            commits: vec![],
            next_offset: None,
        };
        assert_safe_route_trace(&result, "history-commits", "ready", &["serialize"], &[]);
    }

    #[test]
    fn emits_a_safe_route_trace_for_commit_snapshot() {
        let result: GitCommitSnapshotResponse = serde_json::from_value(json!({
            "status":"ready", "project":PRIVATE_PROJECT, "documentId":"fixture",
            "commit":{"hash":"fixture", "shortHash":"fixture", "parents":[], "author":"Synthetic", "authorEmail":"",
                "authorDate":"", "committer":"Synthetic", "committerEmail":"", "committerDate":"", "subject":"fixture", "body":"", "refs":[]},
            "selectedParent":null, "parentOptions":[], "files":[summary_file(PRIVATE_PROJECT, 2), summary_file("b.txt", 4)],
            "limits":GIT_REVIEW_DOCUMENT_LIMITS, "firstBodyCandidates":[],
        })).unwrap();
        assert_safe_route_trace(
            &result,
            "history-commit-snapshot",
            "ready",
            &["resolve", "summary-git", "document-register", "serialize"],
            &summary_counts(2, 6),
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_comparison_snapshot() {
        let revision = json!({"kind":"revision", "requestedRevision":"private-ref", "label":"fixture", "hash":"fixture", "shortHash":"fixture"});
        let result: GitComparisonSnapshotResponse = serde_json::from_value(json!({
            "status":"ready", "project":PRIVATE_PROJECT, "repoRoot":PRIVATE_PROJECT, "documentId":"fixture",
            "mode":"direct", "from": revision, "to": revision, "effectiveFromHash":"fixture",
            "files":[summary_file(PRIVATE_PROJECT, 9)], "limits":GIT_REVIEW_DOCUMENT_LIMITS, "firstBodyCandidates":[],
        })).unwrap();
        assert_safe_route_trace(
            &result,
            "comparison-snapshot",
            "ready",
            &["resolve", "summary-git", "document-register", "serialize"],
            &summary_counts(1, 9),
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_comparison_freshness() {
        let result = GitComparisonFreshnessResponse::NotFound {
            project: PRIVATE_PROJECT.into(),
            endpoint: GitComparisonEndpointSide::From,
            revision: "private-ref".into(),
            message: "No revision private-ref".into(),
        };
        assert_safe_route_trace(
            &result,
            "comparison-freshness",
            "not-found",
            &["serialize"],
            &[],
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_quick_summary() {
        let result = GitQuickSummaryResponse::NotGitRepository {
            project: PRIVATE_PROJECT.into(),
            message: format!("No repository at {PRIVATE_PROJECT}"),
        };
        assert_safe_route_trace(
            &result,
            "quick-summary",
            "not-git-repository",
            &["serialize"],
            &[],
        );
    }

    #[test]
    fn emits_a_safe_route_trace_for_review_document_files() {
        let result = GitReviewDocumentFileBodiesResponse::Stale {
            document_id: "private-ref".into(),
            changed_paths: vec![PRIVATE_PROJECT.into()],
            message: "Snapshot changed".into(),
        };
        assert_safe_route_trace(
            &result,
            "review-document-files",
            "stale",
            &["resolve", "summary-git", "document-register", "serialize"],
            &summary_counts(999, 999),
        );
    }
}
