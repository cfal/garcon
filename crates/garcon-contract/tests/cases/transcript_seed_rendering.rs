use garcon_contract::{
    chat_types::{ChatMessage, parse_chat_message},
    transcript_seed::*,
};
use garcon_js::utf16;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const AT: &str = "2026-01-01T00:00:00.000Z";
const SESSION: &str = "native-session";

fn parsed(mut wire: Value) -> ChatMessage {
    wire["timestamp"] = json!(AT);
    parse_chat_message(&wire).unwrap().unwrap()
}

fn user(content: impl AsRef<str>) -> ChatMessage {
    parsed(json!({"type": "user-message", "content": content.as_ref()}))
}

fn literal(content: impl AsRef<str>) -> ChatMessage {
    parsed(
        json!({"type": "user-message", "content": content.as_ref(), "metadata": {"contentMode": "literal"}}),
    )
}

fn assistant(content: impl AsRef<str>) -> ChatMessage {
    parsed(json!({"type": "assistant-message", "content": content.as_ref()}))
}

fn tool(kind: &str, mut fields: Value) -> ChatMessage {
    fields["type"] = json!(format!("{kind}-tool-use"));
    fields["toolId"] = json!("fixture-tool");
    parsed(fields)
}

fn bash(command: impl AsRef<str>) -> ChatMessage {
    tool("bash", json!({"command": command.as_ref()}))
}

fn carry(messages: &[ChatMessage], limit: usize, summary: Option<&str>) -> CarriedContext {
    create_carryover_transcript(messages, limit as f64, summary)
        .unwrap()
        .unwrap()
}

fn measure(messages: &[ChatMessage], limit: usize) -> Option<CostedCarriedContext> {
    create_carryover_transcript_within_cost(
        messages,
        ProjectionCostBudget {
            maximum_cost: limit as f64,
            cost: &|value| utf16::len(value) as f64,
        },
        None,
    )
}

#[test]
fn preserves_and_identifies_literal_multiline_input_in_both_projection_renderers() {
    let source = "  cat <<'EOF'\nfirst  second\n\t<value> & text\nEOF\n";
    let expected = "<user content-mode=\"literal\">  cat &lt;&lt;'EOF'\nfirst  second\n\t&lt;value&gt; &amp; text\nEOF\n</user>";
    let messages = [literal(source)];
    assert!(carry(&messages, 0, None).prefix.contains(expected));
    assert!(
        measure(&messages, 1000)
            .unwrap()
            .context
            .prefix
            .contains(expected)
    );
    let bounded = [bound_projected_message(literal(format!(
        "{source}{}",
        "x".repeat(10_000)
    )))];
    assert!(carry(&bounded, 0, None).prefix.contains("...</user>"));
    let output = measure(&bounded, 500).unwrap().context.prefix;
    assert!(output.contains("<user content-mode=\"literal\">  cat"));
    assert!(output.contains("first  second\n\t&lt;value&gt; &amp; text"));
    assert!(output.contains("...</user>"));
    assert!(utf16::len(&output) <= 500);
}

#[test]
fn protects_publication_loss_evidence_from_both_budget_ladders() {
    let gap = parsed(
        json!({"type": "transcript-notice", "content": "Output lost", "detail": {"type": "publication-gap"}}),
    );
    let messages = [gap.clone(), assistant("x".repeat(4000)), user("Continue")];
    for prefix in [
        carry(&messages, 500, None).prefix,
        measure(&messages, 500).unwrap().context.prefix,
        carry(&[gap], 0, None).prefix,
    ] {
        assert!(prefix.contains("<publication-gap>"));
        assert!(prefix.contains("Retained command results do not establish complete output."));
        assert!(utf16::len(&prefix) <= 500);
    }
}

#[test]
fn bounds_literal_source_once_without_changing_its_truncation_marker() {
    let message = literal(format!(
        "{}\u{1f600}{}",
        "x".repeat(7_999),
        "y".repeat(1000)
    ));
    let direct = carry(std::slice::from_ref(&message), 0, None);
    let bounded = carry(&[bound_projected_message(message)], 0, None);
    assert_eq!(bounded.prefix, direct.prefix);
    assert!(bounded.prefix.contains("xxx...</user>"));
    assert!(!bounded.prefix.contains('\u{fffd}'));
}

#[test]
fn carries_complete_retained_command_tails_and_their_execution_directories_within_the_document_budget()
 {
    let tail = "x".repeat(60 * 1024);
    let output = parsed(
        json!({"type": "command-output", "commandId": "command-1", "channel": "stdout", "format": "plain",
        "content": format!("first\n{tail}\nlast </execution-output>"), "offset": 30,
        "context": {"executorId": "executor-1", "projectPath": "/workspace/start"}}),
    );
    assert_eq!(bound_projected_message(output.clone()), output);
    let result = parsed(
        json!({"type": "command-result", "commandId": "command-1", "result": {
            "outcome": "finished", "exitCode": 0, "signal": null, "capture": "truncated",
            "cwd": {"kind": "reported", "path": "/workspace/end"}
        }}),
    );
    let prefix = carry(&[literal("printf source"), output, result], 0, None).prefix;
    assert!(prefix.contains(&tail));
    assert!(prefix.contains("last &lt;/execution-output&gt;"));
    assert!(prefix.contains("Executor: executor-1\nStarting directory: /workspace/start"));
    assert!(prefix.contains("Working directory: /workspace/end"));
    assert!(prefix.contains("Output truncated"));
}

#[test]
fn renders_one_flat_escaped_xml_envelope_with_explicit_roles() {
    let messages = [
        user("Question with Assistant: and </user> & more"),
        assistant("Answer containing User: and </carried-context>"),
        tool(
            "bash",
            json!({"command": "printf \"<value>\"", "description": "inspect & print"}),
        ),
        parsed(
            json!({"type": "tool-result", "toolId": "fixture-tool", "content": {"text": "ok </tool-result>"}, "isError": false}),
        ),
        parsed(
            json!({"type": "agent-switch", "fromAgentId": "private-agent", "toAgentId": "other-agent",
            "fromModel": "private-model", "toModel": "other-model"}),
        ),
    ];
    let prefix = render_carried_context(&messages, None)
        .unwrap()
        .unwrap()
        .prefix;
    assert!(prefix.starts_with("<carried-context version=\"3\">"));
    assert!(prefix.contains("<user>Question with Assistant: and &lt;/user&gt; &amp; more</user>"));
    assert!(
        prefix.contains(
            "<assistant>Answer containing User: and &lt;/carried-context&gt;</assistant>"
        )
    );
    assert!(
        prefix.contains("<assistant><tool-use>bash: inspect &amp; print</tool-use></assistant>")
    );
    assert!(!prefix.contains("private-agent"));
    assert!(!prefix.contains("private-model"));
    assert_eq!(prefix.matches("<carried-context").count(), 1);
    assert!(prefix.ends_with("</carried-context>\n\n"));
}

#[test]
fn keeps_newest_complete_elements_within_the_global_budget() {
    let messages = [user("old ".repeat(2000)), assistant("new answer")];
    let prefix = render_carried_context(&messages, Some(420.0))
        .unwrap()
        .unwrap()
        .prefix;
    assert!(utf16::len(&prefix) <= 420);
    assert!(prefix.contains("<earlier-turns-truncated/>"));
    assert!(prefix.contains("<assistant>new answer</assistant>"));
    assert!(prefix.ends_with("</carried-context>\n\n"));
}

#[test]
fn admits_user_turns_before_the_tool_traffic_that_outnumbers_them() {
    let run = bash(format!("command {}", "x".repeat(80)));
    let messages = (0..12)
        .flat_map(|turn| {
            std::iter::once(user(format!("request {turn}")))
                .chain(std::iter::repeat_n(run.clone(), 40))
        })
        .collect::<Vec<_>>();
    let prefix = carry(&messages, 6_000, None).prefix;
    assert!(utf16::len(&prefix) <= 6_000);
    assert!(prefix.contains("<earlier-turns-truncated/>"));
    for turn in 0..12 {
        assert!(prefix.contains(&format!("<user>request {turn}</user>")));
    }
}

#[test]
fn pins_the_newest_turns_whole_so_their_commands_are_not_stranded() {
    let messages = (0..8)
        .flat_map(|turn| {
            [
                user(format!("request {turn}")),
                bash(format!("command-for-turn-{turn}")),
            ]
        })
        .collect::<Vec<_>>();
    let prefix = carry(&messages, 700, None).prefix;
    for turn in 5..8 {
        assert!(prefix.contains(&format!("command-for-turn-{turn}")));
    }
    assert!(!prefix.contains("command-for-turn-4"));
    assert!(prefix.contains("<user>request 0</user>"));
}

#[test]
fn locks_representative_v3_projection_bytes_across_selector_refactors() {
    let messages = (0..5)
        .flat_map(|index| {
            let path = format!("src/file-{index}.ts");
            [
                user(format!("objective-{index} {}", "x".repeat(25))),
                assistant(format!("decision-{index}")),
                tool("read", json!({"filePath": path})),
                tool(
                    "edit",
                    json!({"filePath": path, "oldString": "old", "newString": "new"}),
                ),
                bash(format!("bun test file-{index}")),
            ]
        })
        .collect::<Vec<_>>();
    let prefix = carry(&messages, 700, None).prefix;
    assert_eq!(utf16::len(&prefix), 694);
    assert_eq!(
        format!("{:x}", Sha256::digest(prefix.as_bytes())),
        "63ccfdfe29c53f799a8b0f38c332c7262b5e451a16d218347875aaa4ddb28b44"
    );
}

#[test]
fn bounds_a_projected_message_to_what_the_renderer_reads() {
    let long = user("x".repeat(50_000));
    let bounded = bound_projected_message(long.clone());
    assert!(
        json!(bounded)["content"].as_str().unwrap().len()
            < json!(long)["content"].as_str().unwrap().len()
    );
    assert_eq!(
        carry(&[long], 200_000, None),
        carry(&[bounded], 200_000, None)
    );
    let with_image = parsed(
        json!({"type": "user-message", "content": "look", "images": [
            {"data": "z".repeat(1000), "name": "fixture.png", "mimeType": "image/png"}
        ]}),
    );
    assert!(json!(with_image).get("images").is_some());
    assert!(
        json!(bound_projected_message(with_image))
            .get("images")
            .is_none()
    );
    let small = user("short ask");
    assert_eq!(bound_projected_message(small.clone()), small);
}

#[test]
fn never_lets_a_summary_crowd_out_the_newest_request() {
    let messages = [
        user("the original objective"),
        user(format!("second {}", "s".repeat(5000))),
        user(format!("LATEST {}", "n".repeat(10_000))),
    ];
    let prefix = carry(
        &messages,
        CARRYOVER_INJECTION_MAX_CHARS,
        Some(&"x".repeat(249_000)),
    )
    .prefix;
    assert!(utf16::len(&prefix) <= CARRYOVER_INJECTION_MAX_CHARS);
    assert!(prefix.contains("LATEST"));
    assert!(prefix.contains("the original objective"));
    assert!(prefix.contains("<summary>"));
}

#[test]
fn preserves_summary_whitespace_while_escaping_only_the_carried_envelope() {
    let prefix = carry(
        &[user("newest request")],
        CARRYOVER_INJECTION_MAX_CHARS,
        Some("  Objective\n\n    Keep <path> & command indentation.  "),
    )
    .prefix;
    assert!(prefix.contains(
        "<summary>Objective\n\n    Keep &lt;path&gt; &amp; command indentation.</summary>"
    ));
    assert!(!prefix.contains("Objective Keep"));
}

#[test]
fn never_lets_a_summary_displace_the_pinned_turns_it_sits_beside() {
    let messages = (0..3)
        .map(|turn| user(format!("request {turn}")))
        .chain((0..200).map(|index| bash(format!("command-{index} {}", "x".repeat(140)))))
        .collect::<Vec<_>>();
    let context = carry(
        &messages,
        CARRYOVER_INJECTION_MAX_CHARS,
        Some(&"x".repeat(225_000)),
    );
    assert!(utf16::len(&context.prefix) <= CARRYOVER_INJECTION_MAX_CHARS);
    assert_eq!(context.summary_truncated, Some(true));
    assert!(context.prefix.contains("command-0"));
    assert!(context.prefix.contains("command-199"));
    assert!(context.prefix.contains("<user>request 0</user>"));
}

#[test]
fn aggregates_file_access_per_turn_and_never_carries_results() {
    let read = |path| tool("read", json!({"filePath": path}));
    let edit = |old, new| {
        tool(
            "edit",
            json!({"filePath": "server/auth.ts", "oldString": old, "newString": new}),
        )
    };
    let prefix = carry(&[
        user("fix the redirect"), assistant("tracing the handler"),
        read("server/auth.ts"), read("server/auth.ts"), read("web/session.ts"),
        edit("a", "b"), edit("c", "d"),
        parsed(json!({"type": "tool-result", "toolId": "fixture-tool", "content": {"items": [{"type": "text", "text": "file body"}]}, "isError": false})),
    ], 0, None).prefix;
    assert!(prefix.contains("<files-read>server/auth.ts, web/session.ts</files-read>"));
    assert!(prefix.contains("<files-edited>server/auth.ts (2 edits)</files-edited>"));
    assert!(!prefix.contains("<tool-result>"));
    assert!(!prefix.contains("file body"));
}

#[test]
fn carries_edits_that_name_their_paths_only_through_changes() {
    let message = tool(
        "edit",
        json!({"changes": [{"path": "/repo/a.txt", "kind": "modify"}, {"path": "/repo/b.txt", "kind": "add"}]}),
    );
    let prefix = carry(&[user("apply the patch"), message], 0, None).prefix;
    assert!(prefix.contains("<files-edited>/repo/a.txt, /repo/b.txt</files-edited>"));
}

#[test]
fn renders_an_edit_that_names_no_path_instead_of_dropping_it() {
    let prefix = carry(
        &[
            user("apply the patch"),
            tool("edit", json!({"changes": []})),
        ],
        0,
        None,
    )
    .prefix;
    assert!(!prefix.contains("<files-edited>"));
    assert!(prefix.contains("<tool-use>edit</tool-use>"));
}

#[test]
fn keeps_the_first_ask_when_the_asks_alone_overflow_the_budget() {
    let messages = (0..8)
        .map(|turn| user(format!("request {turn} {}", "x".repeat(80))))
        .collect::<Vec<_>>();
    let prefix = carry(&messages, 500, None).prefix;
    assert!(utf16::len(&prefix) <= 500);
    assert!(prefix.contains("<user>request 0 "));
    assert!(prefix.contains("<user>request 7 "));
    assert!(prefix.contains("<earlier-turns-truncated/>"));
}

#[test]
fn carries_provider_tool_detail_that_previously_rendered_empty() {
    let exec = tool(
        "exec",
        json!({"code": "pytest -q tests/", "language": "bash"}),
    );
    let plan = tool("enter-plan-mode", json!({}));
    let prefix = carry(&[exec, plan], 0, None).prefix;
    assert!(prefix.starts_with("<carried-context version=\"3\">"));
    assert!(prefix.contains("<assistant><tool-use>exec: pytest -q tests/</tool-use></assistant>"));
    assert!(prefix.contains("<tool-use>enter-plan-mode</tool-use>"));
    assert!(!prefix.contains("enter-plan-mode: "));
}

#[test]
fn does_not_split_unicode_code_points_when_fitting_the_newest_element() {
    let prefix = render_carried_context(&[user("\u{1f642}".repeat(2000))], Some(250.0))
        .unwrap()
        .unwrap()
        .prefix;
    assert!(utf16::len(&prefix) <= 250);
    assert!(!prefix.contains('\u{fffd}'));
    assert!(prefix.contains("\u{1f642}...</user>"));
    assert!(
        render_carried_context(&[user("too long")], Some(1.0))
            .unwrap_err()
            .to_string()
            .starts_with("Carried-context budget must be at least")
    );
}

#[test]
fn never_exceeds_any_accepted_carried_context_budget() {
    let messages = [user("old ".repeat(2000)), assistant("new ".repeat(2000))];
    for limit in 221..=500 {
        let context = render_carried_context(&messages, Some(f64::from(limit)))
            .unwrap()
            .unwrap();
        assert!(utf16::len(&context.prefix) <= limit as usize, "{limit}");
    }
}

#[test]
fn returns_no_measured_projection_when_its_minimal_envelope_cannot_fit() {
    let messages = [user("prior")];
    assert!(measure(&messages, 0).is_none());
    assert!(measure(&messages, 1).is_none());
}

fn receipt(
    prefix: &str,
    placement: NativeSeedPlacement,
    format: Option<NativeSeedFormat>,
) -> NativeSeedReceipt {
    create_native_seed_receipt(NativeSeedReceiptInput {
        agent_session_id: SESSION,
        placement,
        prefix,
        format,
    })
    .unwrap()
}

#[test]
fn strips_only_the_exact_receipt_bound_prefix_for_the_current_session() {
    let prefix = carry(&[user("prior")], 0, None).prefix;
    let receipt = receipt(&prefix, NativeSeedPlacement::UserPrefix, None);
    let prompt = |content: &str| {
        parsed(
            json!({"type": "user-message", "content": content, "metadata": {"clientRequestId": "r"}}),
        )
    };
    assert_eq!(
        sanitize_recorded_carried_context(
            vec![prompt(&format!("{prefix}continue"))],
            Some(&receipt),
            Some(SESSION)
        ),
        SanitizeCarriedContextResult::StrippedExact {
            messages: vec![prompt("continue")]
        }
    );
    assert_eq!(receipt.format, NativeSeedFormat::V3Xml);
    let wire = json!(receipt);
    assert!(wire.get("headId").is_none());
    assert_eq!(parse_native_seed_receipt(&wire), Some(receipt));
}

#[test]
fn fails_rewritten_anchored_xml_but_preserves_absent_and_unreceipted_xml() {
    let prefix = carry(&[user("prior")], 0, None).prefix;
    let receipt = receipt(&prefix, NativeSeedPlacement::UserPrefix, None);
    let rewritten = user(format!("{}continue", prefix.replace("prior", "changed")));
    let absent = user("provider compacted the prefix");
    let sanitize =
        |message, receipt, id| sanitize_recorded_carried_context(vec![message], receipt, id);
    assert!(matches!(
        sanitize(rewritten.clone(), Some(&receipt), Some(SESSION)),
        SanitizeCarriedContextResult::Mismatch { .. }
    ));
    assert_eq!(
        sanitize(absent.clone(), Some(&receipt), Some(SESSION)),
        SanitizeCarriedContextResult::Absent {
            messages: vec![absent.clone()]
        }
    );
    assert_eq!(
        sanitize(rewritten.clone(), None, Some(SESSION)),
        SanitizeCarriedContextResult::NotApplicable {
            messages: vec![rewritten]
        }
    );
    assert!(matches!(
        sanitize(absent, Some(&receipt), Some("other-session")),
        SanitizeCarriedContextResult::Mismatch { .. }
    ));
}

#[test]
fn leaves_provider_context_sanitation_to_the_owning_integration() {
    let prefix = carry(&[user("Unicode: \u{1f642}")], 0, None).prefix;
    let receipt = receipt(&prefix, NativeSeedPlacement::ProviderContext, None);
    let messages = vec![user("real prompt")];
    assert_eq!(receipt.code_unit_length as usize, utf16::len(&prefix));
    assert_eq!(
        sanitize_recorded_carried_context(messages.clone(), Some(&receipt), Some(SESSION)),
        SanitizeCarriedContextResult::NotApplicable { messages }
    );
}

#[test]
fn retargets_fork_receipts_only_while_exact_bytes_remain() {
    let prefix = carry(&[user("prior")], 0, None).prefix;
    let receipt = receipt(&prefix, NativeSeedPlacement::UserPrefix, None);
    let mut expected = receipt.clone();
    expected.agent_session_id = "forked-session".into();
    assert_eq!(
        retarget_native_seed_receipt_if_preserved(
            Some(&receipt),
            "forked-session",
            &[user(format!("{prefix}continue"))]
        )
        .unwrap(),
        Some(expected)
    );
    assert!(
        retarget_native_seed_receipt_if_preserved(
            Some(&receipt),
            "forked-session",
            &[user("continue")]
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn sanitizes_legacy_migration_seeds_only_with_an_exact_receipt() {
    let seed = render_transcript_seed(&[user("prior question")], None, None);
    let prefix = format!("{seed}\n\n");
    let receipt = receipt(
        &prefix,
        NativeSeedPlacement::UserPrefix,
        Some(NativeSeedFormat::LegacyV0),
    );
    assert_eq!(
        sanitize_recorded_carried_context(
            vec![user(format!("{prefix}continue"))],
            Some(&receipt),
            Some(SESSION)
        ),
        SanitizeCarriedContextResult::StrippedExact {
            messages: vec![user("continue")]
        }
    );
}

fn progress(content: &str) -> ChatMessage {
    parsed(json!({"type": "assistant-progress", "content": content}))
}

#[test]
fn projects_progress_in_order_without_reasoning_or_live_commands() {
    let note = progress("Note & <tag>\n  with   spaces");
    let reasoning = parsed(json!({"type": "thinking", "content": "hidden reasoning"}));
    assert!(is_projectable_message(&note));
    assert!(!is_projectable_message(&reasoning));
    let messages = [user("question"), note, reasoning, assistant("final answer")];
    let prefix = carry(&messages, 0, None).prefix;
    assert!(prefix.contains("    <user>question</user>\n    <assistant-progress>Note &amp; &lt;tag&gt; with spaces</assistant-progress>\n    <assistant>final answer</assistant>"));
    let messages = [
        user("question"),
        progress("progress words with <garcon-get-chat-id />"),
        assistant("final answer"),
    ];
    let legacy = render_transcript_seed(&messages, None, None);
    assert!(legacy.contains("User: question"));
    assert!(legacy.contains("Assistant: final answer"));
    assert!(!legacy.contains("progress words"));
    let prefix = carry(&messages, 0, None).prefix;
    assert!(prefix.contains("&lt;garcon-get-chat-id /&gt;"));
    assert!(!prefix.contains("<garcon-get-chat-id />"));
}

#[test]
fn bounds_progress_like_assistant_text_and_preserves_short_notes() {
    let long = "x".repeat(8050);
    let ChatMessage::Assistant(answer) = bound_projected_message(assistant(&long)) else {
        panic!("expected assistant text");
    };
    assert_eq!(answer.content.len(), 8000);
    assert_eq!(
        bound_projected_message(progress(&long)),
        progress(&answer.content)
    );
    assert_eq!(
        bound_projected_message(progress("short note")),
        progress("short note")
    );
}

#[test]
fn refits_progress_within_a_measured_budget() {
    assert!(measure(&[progress("only a note")], 10_000).is_some());
    let messages = [
        assistant(
            "lead words that are long enough that the full lead element never fits inside the remaining refit budget",
        ),
        progress("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu"),
    ];
    let result = create_carryover_transcript_within_cost(
        &messages,
        ProjectionCostBudget {
            maximum_cost: 71.0,
            cost: &|text| utf16::len(text).div_ceil(4) as f64,
        },
        None,
    )
    .unwrap();
    assert!(
        result
            .context
            .prefix
            .contains("\n    <assistant-progress>alpha beta ...</assistant-progress>\n")
    );
    assert!(
        result
            .context
            .prefix
            .contains("    <earlier-turns-truncated/>")
    );
}

#[test]
fn trailing_progress_does_not_open_a_turn_under_a_tight_budget() {
    let mut messages: Vec<_> = (0..4)
        .flat_map(|index| [user(format!("u{index}")), assistant(format!("a{index}"))])
        .collect();
    messages.push(progress("note"));
    let prefix = carry(&messages, 351, None).prefix;
    assert_eq!(
        prefix
            .lines()
            .filter(|line| line.starts_with("    <"))
            .collect::<Vec<_>>(),
        [
            "    <earlier-turns-truncated/>",
            "    <user>u0</user>",
            "    <user>u1</user>",
            "    <user>u2</user>",
            "    <user>u3</user>",
            "    <assistant>a3</assistant>",
        ]
    );
}

#[test]
fn aggregates_repeated_reads_across_progress_in_one_turn() {
    let read =
        |id| parsed(json!({"type": "read-tool-use", "toolId": id, "filePath": "/repo/shared.ts"}));
    let messages = [
        user("u0"),
        read("read-1"),
        progress("checking shared file"),
        read("read-2"),
    ];
    let prefix = carry(&messages, 0, None).prefix;
    assert!(prefix.contains("    <assistant-progress>checking shared file</assistant-progress>"));
    assert_eq!(
        prefix
            .lines()
            .filter(|line| line.starts_with("    <files-read>"))
            .collect::<Vec<_>>(),
        ["    <files-read>/repo/shared.ts</files-read>"]
    );
}
