//! Ports `common/__tests__/garcon-agent-prompt.test.js`. Each title that the
//! original renders per prompt family is one test per family here.

use std::time::{Duration, Instant};

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_contract::garcon_command_envelope::{GARCON_ENVELOPE_COMMANDS, GarconEnvelopeCommand};
use garcon_contract::garcon_command_rejection::{
    GarconCommandIssue, GarconCommandIssueEdge, GarconCommandIssueReason,
};
use garcon_contract::garcon_commands::{
    GarconCommandTransform, GarconEdgeCommand, extract_garcon_commands,
};
use garcon_contract::garcon_resume_agent::parse_garcon_resume_agent;
use garcon_contract::garcon_start_agent::parse_garcon_start_agent;

const AT: &str = "2030-01-01T00:00:00.000Z";
const CHILD: &str = "1111111111111111";
const PROMPT_LIMIT: usize = 48 * 1024;

#[derive(Clone, Copy)]
struct Family {
    name: &'static str,
    attributes: &'static str,
}

const START_AGENT: Family = Family {
    name: "start-agent",
    attributes: "ref=\"task\" title=\"Example &amp; test\"",
};
const RESUME_AGENT: Family = Family {
    name: "resume-agent",
    attributes: "ref=\"task\" chat-id=\"1111111111111111\"",
};
const FAMILIES: [Family; 2] = [START_AGENT, RESUME_AGENT];

fn wrap(family: Family, body: &str) -> String {
    format!(
        "<garcon-{} {}>\n{body}\n</garcon-{}>",
        family.name, family.attributes, family.name
    )
}

fn transform(content: &str) -> GarconCommandTransform {
    extract_garcon_commands(&ChatMessage::Assistant(AssistantMessage {
        timestamp: AT.into(),
        content: content.into(),
        questions: None,
    }))
    .unwrap()
}

fn command(name: &str) -> GarconEnvelopeCommand {
    GARCON_ENVELOPE_COMMANDS
        .iter()
        .copied()
        .find(|command| command.as_str() == name)
        .unwrap()
}

fn other(family: Family) -> Family {
    FAMILIES
        .into_iter()
        .find(|other| other.name != family.name)
        .unwrap()
}

fn parse(family: Family, content: &str) -> Option<String> {
    match family.name {
        "start-agent" => parse_garcon_start_agent(content).map(|command| command.prompt),
        "resume-agent" => parse_garcon_resume_agent(content).map(|command| command.prompt),
        _ => unreachable!("the two prompt families"),
    }
}

fn prompts(commands: &[GarconEdgeCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|command| match command {
            GarconEdgeCommand::StartAgent(command) => Some(command.prompt.as_str()),
            GarconEdgeCommand::ResumeAgent(command) => Some(command.prompt.as_str()),
            _ => None,
        })
        .collect()
}

fn is_prompt(command: &GarconEdgeCommand, family: Family, prompt: &str) -> bool {
    match (command, family.name) {
        (GarconEdgeCommand::StartAgent(command), "start-agent") => command.prompt == prompt,
        (GarconEdgeCommand::ResumeAgent(command), "resume-agent") => command.prompt == prompt,
        _ => false,
    }
}

fn issue(family: Family, prefix: &str) -> GarconCommandIssue {
    GarconCommandIssue {
        command: command(family.name),
        reason: GarconCommandIssueReason::Malformed,
        edge: if prefix.is_empty() {
            GarconCommandIssueEdge::Leading
        } else {
            GarconCommandIssueEdge::Trailing
        },
    }
}

fn presets(family: Family) -> impl Iterator<Item = String> {
    [
        wrap(family, "Example.").replace("ref=\"task\"", "ref=\"task\" unknown=\"value\""),
        wrap(family, "Example.").replace("ref=\"task\"", "ref=\"task\" ref=\"duplicate\""),
        wrap(family, "Example.").replace("ref=\"task\"", "ref=\"bad & ref\""),
        wrap(
            family,
            &format!("Unmatched </garcon-{}> closer.", family.name),
        ),
        wrap(
            family,
            &format!("<garcon-{}>Unclosed nested command.", family.name),
        ),
        wrap(
            family,
            &format!("<garcon-{}\n</garcon-{}>", family.name, family.name),
        ),
        wrap(family, "<garcon-schedule\n</garcon-schedule>"),
        wrap(
            family,
            &format!(
                "<garcon-schedule>Misnested </garcon-{}> closer.</garcon-schedule>",
                family.name
            ),
        ),
        wrap(family, "Unclosed <!-- comment"),
        wrap(family, "Unclosed <![CDATA[ section"),
        wrap(family, "Unclosed <? instruction"),
        wrap(family, "Invalid \u{1} control"),
        wrap(family, &"x".repeat(PROMPT_LIMIT + 1)),
    ]
    .into_iter()
    .chain(GARCON_ENVELOPE_COMMANDS.iter().map(move |nested| {
        wrap(
            family,
            &format!("Unmatched </garcon-{}> closer.", nested.as_str()),
        )
    }))
}

fn literal_prompts() -> Vec<String> {
    [
        "Use recovery-<chatId>, List<String>, and Record<string, unknown>.",
        "Run checks && build; keep &amp;, &#60;, and &unknown; unchanged.",
        "Compare a < b, x <= y, and x < 3. It doesn't need XML escaping.",
        "If a<b, don't change it. If x<limit don't retry. Check a<b. It doesn't work.",
        "Preserve <example broken=\" and a <! b as literal text.",
        "<!DOCTYPE html>\n<div title=\"Example\">literal & text</div>",
        "```dart\nfinal result = <String>[\"example\"];\n```",
        "\n  Keep spaces, tabs\tand newlines.\r\n",
        "<garcon-get-chat-id />\n<garcon-schedule every=\"5m\" />",
        "<garcon-resume-agent ref=\"nested\" chat-id=\"2222222222222222\">Example.</garcon-resume-agent>",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn check_preserves(family: Family, prompt: &str) {
    assert_eq!(
        parse(family, &wrap(family, prompt)).as_deref(),
        Some(prompt)
    );
    for prefix in ["", "Summary.\n"] {
        let result = transform(&format!("{prefix}{}\n", wrap(family, prompt)));
        assert_eq!(result.commands.len(), 1);
        assert!(is_prompt(&result.commands[0], family, prompt));
        assert_eq!(result.issues, []);
        assert_eq!(
            result
                .message
                .as_ref()
                .map_or("", |message| message.content.as_str()),
            prefix.trim()
        );
    }
}

fn check_retains_framing(family: Family) {
    for content in presets(family) {
        assert_eq!(parse(family, &content), None, "{content:?}");
    }
    assert_eq!(
        parse(family, &wrap(family, &"x".repeat(PROMPT_LIMIT)))
            .unwrap()
            .len(),
        PROMPT_LIMIT
    );
    assert_eq!(
        extract_garcon_commands(&ChatMessage::Assistant(AssistantMessage {
            timestamp: AT.into(),
            content: format!("```xml\n{}\n```", wrap(family, "Example.")),
            questions: None,
        })),
        None
    );
}

fn check_ambiguous_suffix(family: Family) {
    for prefix in ["", "Summary.\n"] {
        for nested in [
            "<garcon-schedule every=\"5m\" />".to_owned(),
            format!("<garcon-{} />", family.name),
        ] {
            let content = format!(
                "{prefix}{}",
                wrap(
                    family,
                    &format!("Example </garcon-{}>\n{nested}", family.name)
                )
            );
            let result = transform(&content);
            assert!(result.commands.is_empty());
            assert_eq!(result.message.unwrap().content, content);
            assert_eq!(result.issues.len(), 1);
        }
    }
    assert_eq!(
        prompts(
            &transform(&format!(
                "{}\n{}",
                wrap(family, "First."),
                wrap(family, "Second.")
            ))
            .commands
        ),
        ["First.", "Second."]
    );
}

fn check_complete_suffix(family: Family) {
    for prefix in ["", "Summary.\n"] {
        for sheltered_opener in [
            format!("<!-- <garcon-{}> -->", family.name),
            format!("<![CDATA[<garcon-{}>]]>", family.name),
            format!("<?example <garcon-{}> ?>", family.name),
            format!("<example attr=\"<garcon-{}>\">", family.name),
            format!("```xml\n<garcon-{}>\n```", family.name),
            format!("~~~xml\n<garcon-{}>\n~~~", family.name),
        ] {
            let content = format!(
                "{prefix}{}",
                wrap(
                    family,
                    &format!(
                        "Text </garcon-{}>\n<garcon-stop-agent chat-id=\"{CHILD}\" remove=\"true\" />\n{sheltered_opener}",
                        family.name
                    )
                )
            );
            let result = transform(&content);
            assert!(result.commands.is_empty());
            assert_eq!(result.issues.len(), 1);
            assert_eq!(result.message.unwrap().content, content);
        }
        let content = format!(
            "{prefix}{}\n{}\n</garcon-{}>",
            wrap(family, "First."),
            wrap(family, "Second."),
            family.name
        );
        assert!(transform(&content).commands.is_empty());
    }
}

fn check_incomplete_siblings(family: Family) {
    for prefix in ["", "Summary.\n"] {
        for sibling in [
            format!("<garcon-{}\n</garcon-{}>", family.name, family.name),
            format!(
                "<garcon-send-message>\n<garcon-{}\n</garcon-{}>\n</garcon-send-message>",
                family.name, family.name
            ),
        ] {
            let content = format!(
                "{prefix}{}\n<garcon-stop-agent chat-id=\"{CHILD}\" remove=\"true\" />\n{sibling}",
                wrap(family, "Use List<String>.")
            );
            let result = transform(&content);
            assert!(result.commands.is_empty());
            assert_eq!(result.issues.len(), 1);
            assert_eq!(result.message.unwrap().content, content);
        }
    }
}

fn check_orphan_closers(family: Family) {
    let other = other(family);
    for prefix in ["", "Summary.\n"] {
        let sibling = format!(
            "<garcon-{} {}>Unintended work. </garcon-{}></garcon-{}>",
            other.name, other.attributes, family.name, other.name
        );
        let content = format!(
            "{prefix}{}\n<garcon-stop-agent chat-id=\"{CHILD}\" remove=\"true\" />\n{sibling}",
            wrap(family, "Example.")
        );
        let result = transform(&content);
        assert!(result.commands.is_empty());
        assert_eq!(result.issues, [issue(family, prefix)]);
        assert_eq!(result.message.unwrap().content, content);
    }
}

fn check_unbalanced_native_siblings(family: Family) {
    let other = other(family);
    let orphan = format!("Unmatched </garcon-{}> closer.", family.name);
    for native in GARCON_ENVELOPE_COMMANDS
        .iter()
        .filter(|name| !FAMILIES.iter().any(|prompt| prompt.name == name.as_str()))
    {
        let sibling_attributes = if native.as_str() == "send-message" {
            format!(" to=\"{CHILD}\" hide-sender=\"false\"")
        } else {
            String::new()
        };
        for body in [
            orphan.clone(),
            format!("<garcon-{}>{orphan}</garcon-{}>", other.name, other.name),
        ] {
            let sibling = format!(
                "<garcon-{}{sibling_attributes}>{body}</garcon-{}>",
                native.as_str(),
                native.as_str()
            );
            for prefix in ["", "Summary.\n"] {
                let content = format!(
                    "{prefix}{}\n<garcon-stop-agent chat-id=\"{CHILD}\" remove=\"true\" />\n{sibling}",
                    wrap(family, "Example.")
                );
                let result = transform(&content);
                assert!(result.commands.is_empty());
                assert_eq!(result.issues, [issue(family, prefix)]);
                assert_eq!(result.message.unwrap().content, content);
            }
        }
    }
}

fn check_standalone_literal(family: Family) {
    let body = format!("Documentation quotes </garcon-{}> literally.", family.name);
    let send = format!(
        "<garcon-send-message to=\"{CHILD}\" hide-sender=\"false\">{body}</garcon-send-message>"
    );
    for prefix in ["", "Summary.\n"] {
        let result = transform(&format!("{prefix}{send}"));
        let [GarconEdgeCommand::SendMessage { body: sent, .. }] = result.commands.as_slice() else {
            panic!("one literal send-message command");
        };
        assert_eq!(sent, &body);
        assert_eq!(result.issues, []);
        assert_eq!(
            result
                .message
                .as_ref()
                .map_or("", |message| message.content.as_str()),
            prefix.trim()
        );
    }
}

fn check_prose_between(family: Family) {
    for prose in [
        "Compare a<b. It doesn't work.".to_owned(),
        format!("He wrote a<b \"c <!-- </garcon-{}> -->", family.name),
        format!("```xml\n{}\n```", wrap(family, "Fenced example.")),
        format!("~~~xml\n{}\n~~~", wrap(family, "Fenced example.")),
        format!(
            "   ````xml\r\n{}\r\n   ````",
            wrap(family, "Fenced example.")
        ),
    ] {
        let content = format!(
            "{}\n{prose}\n{}",
            wrap(family, "First."),
            wrap(family, "Second.")
        );
        let result = transform(&content);
        assert_eq!(prompts(&result.commands), ["First.", "Second."]);
        assert_eq!(result.commands.len(), 2);
        assert_eq!(result.issues, []);
        assert_eq!(result.message.unwrap().content, prose.trim_start());
    }
}

fn check_separate_envelope(family: Family) {
    for body in [
        format!("<!-- </garcon-{}> -->", family.name),
        format!("Compare a<b. <!-- </garcon-{}> -->", family.name),
        format!("<![CDATA[</garcon-{}>]]>", family.name),
        format!("<?example </garcon-{}> ?>", family.name),
        format!(
            "<garcon-{}>Balanced example.</garcon-{}>",
            family.name, family.name
        ),
    ] {
        let send = format!(
            "<garcon-send-message to=\"{CHILD}\" hide-sender=\"false\">{body}</garcon-send-message>"
        );
        for prefix in ["", "Summary.\n"] {
            let result = transform(&format!("{prefix}{}\n{send}", wrap(family, "First.")));
            assert_eq!(result.commands.len(), 2);
            assert!(is_prompt(&result.commands[0], family, "First."));
            assert!(matches!(
                &result.commands[1],
                GarconEdgeCommand::SendMessage { body: sent, .. } if *sent == body
            ));
            assert_eq!(result.issues, []);
        }
    }
    let separated = format!(
        "{}\nSummary.\n```\n<example />\n```\n{}",
        wrap(family, "First."),
        wrap(family, "Second.")
    );
    assert_eq!(
        prompts(&transform(&separated).commands),
        ["First.", "Second."]
    );
}

fn check_unrelated_suffix(family: Family) {
    let other = other(family);
    let malformed = format!("<garcon-{}\n", other.name);
    let result = transform(&format!(
        "{}\n{}\n{malformed}",
        wrap(family, "First."),
        wrap(family, "Second.")
    ));
    assert_eq!(prompts(&result.commands), ["First.", "Second."]);
    assert_eq!(result.commands.len(), 2);
    assert_eq!(result.issues, [issue(other, "")]);
    assert_eq!(result.message.unwrap().content, malformed);
}

fn check_incomplete_nested_openers(family: Family) {
    for prefix in ["", "Summary.\n"] {
        let malformed = wrap(family, "<garcon-schedule\n</garcon-schedule>");
        let result = transform(&format!(
            "{prefix}{malformed}\n<garcon-schedule in=\"5m\" />"
        ));
        assert!(matches!(
            result.commands.as_slice(),
            [GarconEdgeCommand::Schedule(_)]
        ));
        assert_eq!(result.issues, [issue(family, prefix)]);
        assert_eq!(
            result.message.unwrap().content,
            format!("{prefix}{malformed}")
        );
    }
}

fn check_prompt_command_chains(prefix: &str) {
    let commands: Vec<_> = (0..4_000)
        .map(|index| {
            let family = FAMILIES[index % FAMILIES.len()];
            wrap(family, "Synthetic.")
        })
        .collect();
    let content = format!("{prefix}{}", commands.join("\n"));
    let started = Instant::now();
    let result = transform(&content);
    assert_eq!(result.commands.len(), commands.len());
    assert_eq!(result.issues, []);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "scanning took {:?}",
        started.elapsed()
    );
}

#[test]
fn start_agent_preserves_without_dispatching_nested_text() {
    for prompt in literal_prompts() {
        check_preserves(START_AGENT, &prompt);
    }
    check_preserves(
        START_AGENT,
        "<!-- </garcon-start-agent> -->\n<![CDATA[</garcon-start-agent>]]>",
    );
}

#[test]
fn resume_agent_preserves_without_dispatching_nested_text() {
    for prompt in literal_prompts() {
        check_preserves(RESUME_AGENT, &prompt);
    }
    check_preserves(
        RESUME_AGENT,
        "<!-- </garcon-resume-agent> -->\n<![CDATA[</garcon-resume-agent>]]>",
    );
}

#[test]
fn start_agent_retains_strict_framing_attributes_and_text_limits() {
    check_retains_framing(START_AGENT);
}

#[test]
fn resume_agent_retains_strict_framing_attributes_and_text_limits() {
    check_retains_framing(RESUME_AGENT);
}

#[test]
fn start_agent_never_dispatches_an_apparent_suffix_inside_an_ambiguously_closed_prompt() {
    check_ambiguous_suffix(START_AGENT);
}

#[test]
fn resume_agent_never_dispatches_an_apparent_suffix_inside_an_ambiguously_closed_prompt() {
    check_ambiguous_suffix(RESUME_AGENT);
}

#[test]
fn start_agent_checks_the_complete_suffix_rather_than_trusting_an_opener_substring() {
    check_complete_suffix(START_AGENT);
}

#[test]
fn resume_agent_checks_the_complete_suffix_rather_than_trusting_an_opener_substring() {
    check_complete_suffix(RESUME_AGENT);
}

#[test]
fn start_agent_never_uses_incomplete_sibling_openers_as_shielding() {
    check_incomplete_siblings(START_AGENT);
}

#[test]
fn resume_agent_never_uses_incomplete_sibling_openers_as_shielding() {
    check_incomplete_siblings(RESUME_AGENT);
}

#[test]
fn start_agent_rejects_orphan_closers_hidden_inside_a_different_prompt_family() {
    check_orphan_closers(START_AGENT);
}

#[test]
fn resume_agent_rejects_orphan_closers_hidden_inside_a_different_prompt_family() {
    check_orphan_closers(RESUME_AGENT);
}

#[test]
fn start_agent_never_uses_unbalanced_native_siblings_as_shielding() {
    check_unbalanced_native_siblings(START_AGENT);
}

#[test]
fn resume_agent_never_uses_unbalanced_native_siblings_as_shielding() {
    check_unbalanced_native_siblings(RESUME_AGENT);
}

#[test]
fn start_agent_does_not_change_standalone_literal_messages_containing_orphan_closers() {
    check_standalone_literal(START_AGENT);
}

#[test]
fn resume_agent_does_not_change_standalone_literal_messages_containing_orphan_closers() {
    check_standalone_literal(RESUME_AGENT);
}

#[test]
fn start_agent_preserves_ordinary_prose_and_complete_fenced_examples_between_edge_commands() {
    check_prose_between(START_AGENT);
}

#[test]
fn resume_agent_preserves_ordinary_prose_and_complete_fenced_examples_between_edge_commands() {
    check_prose_between(RESUME_AGENT);
}

#[test]
fn start_agent_ignores_its_closing_delimiter_inside_a_separate_message_envelope() {
    check_separate_envelope(START_AGENT);
}

#[test]
fn resume_agent_ignores_its_closing_delimiter_inside_a_separate_message_envelope() {
    check_separate_envelope(RESUME_AGENT);
}

#[test]
fn start_agent_does_not_blame_earlier_prompts_for_an_unrelated_incomplete_suffix() {
    check_unrelated_suffix(START_AGENT);
}

#[test]
fn resume_agent_does_not_blame_earlier_prompts_for_an_unrelated_incomplete_suffix() {
    check_unrelated_suffix(RESUME_AGENT);
}

#[test]
fn start_agent_rejects_incomplete_nested_openers_without_exposing_later_commands() {
    check_incomplete_nested_openers(START_AGENT);
}

#[test]
fn resume_agent_rejects_incomplete_nested_openers_without_exposing_later_commands() {
    check_incomplete_nested_openers(RESUME_AGENT);
}

#[test]
fn scans_long_prompt_command_chains_once_with_an_empty_prefix() {
    check_prompt_command_chains("");
}

#[test]
fn scans_long_prompt_command_chains_once_with_a_summary_prefix() {
    check_prompt_command_chains("Summary.\n");
}

#[test]
fn scans_comparison_heavy_suffix_lines_without_repeatedly_searching_their_remainder() {
    let command = "<garcon-start-agent ref=\"task\">Synthetic.</garcon-start-agent>";
    let prose = "Compare a<b. It doesn't work. ".repeat(64_000);
    let started = Instant::now();
    let result = transform(&format!("{command}\n{prose}\n{command}"));
    assert_eq!(result.commands.len(), 2);
    assert_eq!(result.issues, []);
    assert_eq!(result.message.unwrap().content, prose.trim_end());
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "scanning took {:?}",
        started.elapsed()
    );
}
