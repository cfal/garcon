#[cfg(target_os = "linux")]
use std::process::Command;
use std::thread;

use garcon_agent_codex::{
    app_server::converter::convert_codex_raw_code_mode_item,
    code_mode_command_parser::project_codex_code_mode_commands,
    fork_transcript::rewrite_codex_fork_transcript_entry,
    history_normalizer::CodexJsonlNormalizationContext,
    legacy_history_projection::LegacyCodexProjection,
};
use garcon_agents_common::forking::fork_jsonl::{ForkEntryRewrite, ForkTranscriptEntryContext};
use garcon_cases::{CaseError, replay, text};
use garcon_contract::chat_types::{ChatMessage, ToolUseChatMessage};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};

const SOURCE_LIMIT: usize = 64 * 1024;
const MIB: usize = 1024 * 1024;
// Linux callers run on the 8 MiB main thread, tokio's blocking pool uses
// 2 MiB, and the Windows MSVC main thread reserves 1 MiB.
const CALLER_STACKS: [usize; 3] = [8 * MIB, 2 * MIB, MIB];
const EXEC: &str = "const r=await tools.exec_command({cmd:\"x\"});";
const TIMESTAMP: &str = "2026-01-01T00:00:00.000Z";

#[test]
fn code_mode_projection_matches_acorn() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/code-mode-command-parser"
        ),
        |function, args| {
            if function != "projectCodexCodeModeCommands" {
                return Err(CaseError::unhandled(function));
            }
            let source = text(function, args.first())?.expect("recorded program text");
            Ok(json!(project_codex_code_mode_commands(source)))
        },
    );
}

#[test]
fn deepest_reporters_at_the_size_limit_project_on_every_caller_stack() {
    let text_call = format!("{EXEC}text(");
    let sources = [
        filled(&text_call, "[", "1", "]", ");"),
        filled(&text_call, "(", "1", ")", ");"),
        filled(&text_call, "`${", "1", "}`", ");"),
        filled(&text_call, "!", "1", "", ");"),
        filled(&text_call, "1?", "0", ":0", ");"),
        filled(EXEC, "{", "", "}", ""),
        filled(&format!("{EXEC}const a="), "[", "0", "]", ";"),
        filled(&text_call, "([", "1", "])", ");"),
        filled(
            &text_call,
            "[",
            &format!("/{}a{}/", "(".repeat(4096), ")".repeat(4096)),
            "]",
            ");",
        ),
    ];
    for stack in CALLER_STACKS {
        for source in &sources {
            assert_eq!(projected_on(stack, source), Some(vec!["x".to_owned()]));
        }
    }
}

#[test]
fn deep_sources_without_a_command_return_none_on_every_caller_stack() {
    let sources = [
        filled(
            "const a=",
            "[",
            "0",
            "]",
            ";const r=await Promise.all(a.map((c)=>tools.exec_command({cmd:c})));",
        ),
        "(".repeat(SOURCE_LIMIT),
        "([".repeat(SOURCE_LIMIT / 2),
        filled("", "[", "a", "]", "=1;"),
        filled("(", "[", "a", "]", ")=>0;"),
        "[".repeat(SOURCE_LIMIT),
        "{".repeat(SOURCE_LIMIT),
        format!("const {}", "[".repeat(SOURCE_LIMIT - 6)),
        "`${".repeat(SOURCE_LIMIT / 3),
    ];
    for stack in CALLER_STACKS {
        for source in &sources {
            assert_eq!(projected_on(stack, source), None);
        }
    }
}

#[test]
fn regex_literals_project_up_to_the_bracket_bound() {
    let groups = |depth: usize| regex(&"(".repeat(depth), "a", &")".repeat(depth), "");
    let classes = |depth: usize| regex(&"[".repeat(depth), "a", &"]".repeat(depth), "v");
    let unclosed = |depth: usize| regex(&"(".repeat(depth), "", "", "");
    for stack in CALLER_STACKS {
        assert_eq!(
            projected_on(stack, &groups(4096)),
            Some(vec!["x".to_owned()])
        );
        assert_eq!(
            projected_on(stack, &classes(4096)),
            Some(vec!["x".to_owned()])
        );
        assert_eq!(projected_on(stack, &groups(4097)), None);
        assert_eq!(projected_on(stack, &unclosed(4096)), None);
        assert_eq!(projected_on(stack, &unclosed(SOURCE_LIMIT - 64)), None);
    }
}

#[test]
fn live_conversion_renders_deep_input_as_a_plain_exec_row() {
    let messages = on_stack(MIB, || {
        convert_codex_raw_code_mode_item(&exec_item(), TIMESTAMP, &mut IndexMap::new())
    });
    assert_plain_exec_row(&messages);
}

#[test]
fn rollout_import_renders_deep_input_as_a_plain_exec_row() {
    let messages = on_stack(MIB, || {
        LegacyCodexProjection::default()
            .project(
                &rollout_entry(exec_item()),
                &CodexJsonlNormalizationContext::default(),
            )
            .unwrap()
            .unwrap()
            .canonical
    });
    assert_plain_exec_row(&messages);
}

#[test]
fn fork_rewrite_keeps_deep_input_as_a_plain_exec_entry() {
    let rewrite = on_stack(MIB, || {
        match rewrite_codex_fork_transcript_entry(
            &Opaque::from_value(rollout_entry(exec_item())),
            &fork_context(1),
        )
        .unwrap()
        {
            ForkEntryRewrite::Unchanged => None,
            ForkEntryRewrite::Replace(entry) => Some(entry.into_value()),
            ForkEntryRewrite::Undefined => panic!("Codex does not drop the native entry"),
        }
    });
    assert_eq!(rewrite, None);
}

#[test]
fn fork_rewrite_cuts_a_deep_projected_batch_on_the_smallest_stack() {
    let input = filled(
        "const r=await Promise.all([tools.exec_command({cmd:\"a\"}),tools.exec_command({cmd:\"b\"})]);text(",
        "(",
        "1",
        ")",
        ");",
    );
    let item = json!({"type":"custom_tool_call","name":"exec","call_id":"call-deep","input":input});
    let prefix = on_stack(MIB, move || {
        match rewrite_codex_fork_transcript_entry(
            &Opaque::from_value(rollout_entry(item)),
            &fork_context(1),
        )
        .unwrap()
        {
            ForkEntryRewrite::Replace(entry) => entry.into_value()["payload"]["input"].clone(),
            _ => panic!("the deep batch is cut to its first command"),
        }
    });
    let prefix = prefix.as_str().unwrap().to_owned();
    assert_eq!(projected_on(MIB, &prefix), Some(vec!["a".to_owned()]));
}

#[cfg(target_os = "linux")]
const STREAM_CHILD: &str = "GARCON_CODE_MODE_STREAM_CHILD";

#[cfg(target_os = "linux")]
#[test]
fn hostile_inputs_in_sequence_release_each_grown_stack() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "code_mode_command_parser::hostile_input_stream_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(STREAM_CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// Runs alone in a child process so that other tests cannot move its resident
// set. Each call touches about 30 MiB of thread stack in release and 327 MiB in
// debug; a stack kept past its call would add that to the resident set.
#[cfg(target_os = "linux")]
#[test]
fn hostile_input_stream_child() {
    if std::env::var_os(STREAM_CHILD).is_none() {
        return;
    }
    let growth = on_stack(MIB, || {
        let source = "(".repeat(SOURCE_LIMIT);
        assert_eq!(project_codex_code_mode_commands(&source), None);
        let settled = resident_bytes();
        for _ in 0..16 {
            assert_eq!(project_codex_code_mode_commands(&source), None);
        }
        resident_bytes().saturating_sub(settled)
    });
    eprintln!("resident growth over 16 hostile inputs: {growth} bytes");
    assert!(growth < 16 * MIB, "resident set grew by {growth} bytes");
}

#[cfg(target_os = "linux")]
fn resident_bytes() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kib: usize = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.trim().strip_suffix("kB"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap();
    kib * 1024
}

fn filled(prefix: &str, open: &str, leaf: &str, close: &str, suffix: &str) -> String {
    let depth =
        (SOURCE_LIMIT - prefix.len() - leaf.len() - suffix.len()) / (open.len() + close.len());
    let source = format!(
        "{prefix}{}{leaf}{}{suffix}",
        open.repeat(depth),
        close.repeat(depth)
    );
    assert!(source.len() <= SOURCE_LIMIT && source.len() + open.len() + close.len() > SOURCE_LIMIT);
    source
}

fn regex(open: &str, leaf: &str, close: &str, flags: &str) -> String {
    format!("{EXEC}text(/{open}{leaf}{close}/{flags});")
}

fn deep_input() -> String {
    format!("{}0{}", "(".repeat(32_767), ")".repeat(32_767))
}

fn exec_item() -> Value {
    json!({"type":"custom_tool_call","name":"exec","call_id":"call-deep","input":deep_input()})
}

fn rollout_entry(payload: Value) -> Value {
    json!({"type":"response_item","timestamp":TIMESTAMP,"payload":payload})
}

fn fork_context(retained: u64) -> ForkTranscriptEntryContext {
    ForkTranscriptEntryContext {
        source_agent_session_id: "source".into(),
        target_agent_session_id: "target".into(),
        retained_message_count: Some(retained),
    }
}

fn assert_plain_exec_row(messages: &[ChatMessage]) {
    let [ChatMessage::ToolUse(ToolUseChatMessage::Exec { tool_id, code, .. })] = messages else {
        panic!("expected one Exec row, got {messages:?}");
    };
    assert_eq!(tool_id, "call-deep");
    assert_eq!(*code, deep_input());
}

fn projected_on(stack: usize, source: &str) -> Option<Vec<String>> {
    let source = source.to_owned();
    on_stack(stack, move || {
        project_codex_code_mode_commands(&source).map(|projection| projection.commands)
    })
}

fn on_stack<T: Send + 'static>(bytes: usize, run: impl FnOnce() -> T + Send + 'static) -> T {
    thread::Builder::new()
        .stack_size(bytes)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap()
}
