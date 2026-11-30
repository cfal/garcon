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

mod workbench_trace;
use workbench_trace::TraceTimings;
pub(super) use workbench_trace::WorkbenchTrace;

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

pub(super) fn traces(method: GitMethod) -> bool {
    use GitMethod::*;
    matches!(
        method,
        GetHistoryCommits
            | GetCommitSnapshot
            | GetWorkbenchSnapshot
            | GetWorkingTreeFingerprint
            | GetQuickSummary
            | GetReviewDocumentFileBodies
            | GetComparisonSnapshot
            | GetComparisonFreshness
    )
}

pub(super) fn trace_response(
    method: GitMethod,
    result: &impl Serialize,
    diagnostics: Option<GitOperationDiagnostics>,
    started: Instant,
    workbench: Option<WorkbenchTrace>,
) -> RouteResult {
    static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("routes:git"));
    trace_response_with_logger(method, result, diagnostics, started, workbench, &*LOGGER)
}

fn trace_response_with_logger(
    method: GitMethod,
    result: &impl Serialize,
    diagnostics: Option<GitOperationDiagnostics>,
    started: Instant,
    workbench: Option<WorkbenchTrace>,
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
    if let Some(workbench) = workbench {
        workbench.log(
            logger,
            diagnostics.as_ref(),
            body.len(),
            TraceTimings {
                total: duration,
                git: git_duration,
                call: elapsed,
                serialize: rendered,
            },
        );
    }
    let mut phases = diagnostics.map_or_else(Vec::new, |diagnostics| diagnostics.metrics.phases);
    if matches!(
        method,
        GitMethod::GetCommitSnapshot
            | GitMethod::GetWorkbenchSnapshot
            | GitMethod::GetComparisonSnapshot
    ) {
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
    let mut timing = format!("total;dur={duration:.1}, git;dur={git_duration:.1}");
    for phase in phases {
        let phase_name = serde_json::to_value(phase.name)?;
        if let Some(name) = phase_name.as_str() {
            timing.push_str(&format!(", {name};dur={:.1}", phase.duration_ms.0));
        }
    }
    timing.push_str(&format!(", serialize;dur={rendered:.1}"));
    Ok(Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .header("server-timing", timing)
        .body(Some(Bytes::from(body)))?)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use garcon_base::log::{LogLevel, LogMethod, Sink};
    use garcon_contract::git_diagnostics::{GitCommandDiagnostics, GitReviewRouteMetrics};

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
            GitMethod::GetReviewDocumentFileBodies,
            &result,
            Some(diagnostics),
            Instant::now(),
            None,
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

    fn assert_safe_workbench_trace(
        method: GitMethod,
        trace: WorkbenchTrace,
        route: &str,
        expected_phases: &[&str],
    ) -> Value {
        let logs = Logs::default();
        let logger = ScopedLogger::with_sink("routes:git", LogLevel::Debug, &logs);
        let result = json!({"status":"ready", "project":"/private/\u{e9}-project"});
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
                phases: vec![GitReviewRoutePhase {
                    name: GitReviewRoutePhaseName::Resolve,
                    duration_ms: Number(2.5),
                }],
                file_count: Some(Number(999.0)),
                row_count: Some(Number(999.0)),
                cache_hits: Some(Number(2.0)),
                batch_count: Some(Number(3.0)),
                bisection_count: Some(Number(0.0)),
            },
        };
        let response = trace_response_with_logger(
            method,
            &result,
            Some(diagnostics),
            Instant::now(),
            Some(trace),
            &logger,
        )
        .unwrap();
        assert_eq!(response.status(), http::StatusCode::OK);
        assert!(response.headers().contains_key("server-timing"));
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
        assert_eq!(fields["route"], route);
        assert_eq!(fields["status"], "ready");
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
        }
        fields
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

    #[test]
    fn emits_a_safe_route_trace_for_successful_workbench_snapshot_loads() {
        let fields = assert_safe_workbench_trace(
            GitMethod::GetWorkbenchSnapshot,
            WorkbenchTrace::Snapshot {
                counts: Some((1, 7.0)),
            },
            "workbench-snapshot",
            &["resolve", "summary-git", "serialize"],
        );
        assert_eq!(fields["phases"][0]["durationMs"], 3);
        let counts = [
            "fileCount",
            "rowCount",
            "cacheHits",
            "batchCount",
            "bisectionCount",
        ];
        assert_eq!(
            fields
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [TRACE_FIELDS, &counts].concat()
        );
        for (key, value) in counts.into_iter().zip([1, 7, 2, 3, 0]) {
            assert_eq!(fields[key], value);
        }
    }

    #[test]
    fn emits_a_safe_route_trace_for_successful_workbench_fingerprint_loads() {
        let fields = assert_safe_workbench_trace(
            GitMethod::GetWorkingTreeFingerprint,
            WorkbenchTrace::Fingerprint { status: "ready" },
            "working-tree-fingerprint",
            &["serialize"],
        );
        assert_eq!(
            fields
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            TRACE_FIELDS
        );
    }
}
