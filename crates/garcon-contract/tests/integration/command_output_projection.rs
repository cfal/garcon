//! Tests command output projection, mirroring
//! `contract/__tests__/command-output-projection.test.js`.

use garcon_contract::chat_types::{
    ChatMessage, CommandOutputChannel, CommandOutputFormat, CommandOutputMessage,
    CommandResultMessage, TranscriptNoticeMessage,
};
use garcon_contract::command_output::{
    CommandCapture, CommandOutcome, CommandOutcomeKind, CommandOutputContext,
    CommandWorkingDirectory,
};
use garcon_contract::command_output_projection::project_command_output;
use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;

const AT: &str = "2026-01-01T00:00:00.000Z";

fn context() -> Option<CommandOutputContext> {
    Some(CommandOutputContext {
        executor_id: "local".to_owned(),
        project_path: "/workspace".to_owned(),
    })
}

fn output(
    command_id: &str,
    channel: CommandOutputChannel,
    format: CommandOutputFormat,
    content: &str,
    offset: u64,
) -> ChatMessage {
    ChatMessage::CommandOutput(CommandOutputMessage {
        timestamp: AT.to_owned(),
        command_id: command_id.to_owned(),
        channel,
        format,
        content: content.to_owned(),
        context: context(),
        offset,
    })
}

fn stdout(content: &str, offset: u64) -> ChatMessage {
    output(
        "command-1",
        CommandOutputChannel::Stdout,
        CommandOutputFormat::Markdown,
        content,
        offset,
    )
}

fn stderr(content: &str, format: CommandOutputFormat) -> ChatMessage {
    output(
        "command-1",
        CommandOutputChannel::Stderr,
        format,
        content,
        0,
    )
}

fn outcome(
    kind: CommandOutcomeKind,
    exit_code: Option<u64>,
    capture: CommandCapture,
) -> CommandOutcome {
    CommandOutcome {
        outcome: kind,
        exit_code,
        signal: None,
        capture,
        cwd: CommandWorkingDirectory::Reported {
            path: "/workspace".to_owned(),
        },
    }
}

fn terminal() -> ChatMessage {
    ChatMessage::CommandResult(CommandResultMessage::new(
        AT.to_owned(),
        "command-1".to_owned(),
        outcome(
            CommandOutcomeKind::Finished,
            Some(0),
            CommandCapture::Complete,
        ),
    ))
}

fn gap(content: &str) -> ChatMessage {
    ChatMessage::Notice(TranscriptNoticeMessage {
        timestamp: AT.to_owned(),
        content: content.to_owned(),
        detail: Some(TranscriptNoticeDetail::PublicationGap),
        title: None,
    })
}

fn some(messages: Vec<ChatMessage>) -> Vec<Option<ChatMessage>> {
    messages.into_iter().map(Some).collect()
}

fn output_message(message: &ChatMessage) -> &CommandOutputMessage {
    let ChatMessage::CommandOutput(output) = message else {
        panic!("a command output");
    };
    output
}

fn literal(message: &ChatMessage) -> CommandOutputMessage {
    CommandOutputMessage {
        format: CommandOutputFormat::Plain,
        ..output_message(message).clone()
    }
}

#[test]
fn renders_truncated_or_incomplete_capture_literally_even_at_offset_zero() {
    for capture in [CommandCapture::Truncated, CommandCapture::Incomplete] {
        let result = ChatMessage::CommandResult(CommandResultMessage::new(
            AT.to_owned(),
            "command-1".to_owned(),
            outcome(CommandOutcomeKind::Finished, Some(0), capture),
        ));
        let messages = some(vec![stdout("# retained", 0), result]);
        assert_eq!(
            project_command_output(&messages)[&0].format,
            CommandOutputFormat::Plain
        );
    }
}

#[test]
fn does_not_promote_a_delivered_prefix_when_a_gap_precedes_the_complete_native_result() {
    let messages = some(vec![
        stdout("```text\nprefix", 0),
        gap("Reload native history."),
        terminal(),
    ]);
    assert_eq!(
        project_command_output(&messages)[&0].format,
        CommandOutputFormat::Plain
    );
    let messages = some(vec![
        gap("Reload native history."),
        stdout("# complete", 0),
        terminal(),
    ]);
    assert_eq!(
        project_command_output(&messages)[&1].format,
        CommandOutputFormat::Markdown
    );
    let messages = some(vec![
        stdout("# complete", 0),
        terminal(),
        gap("Reload native history."),
    ]);
    assert_eq!(
        project_command_output(&messages)[&0].format,
        CommandOutputFormat::Markdown
    );
}

#[test]
fn preserves_complete_stdout_and_separate_stderr_without_copying_unchanged_records() {
    let out = stdout("# complete", 0);
    let error = stderr("diagnostic", CommandOutputFormat::Plain);
    let messages = some(vec![out, error, terminal()]);
    let result = project_command_output(&messages);
    assert_eq!(result.keys().copied().collect::<Vec<_>>(), [0, 1]);
    for (index, projection) in result {
        assert!(std::ptr::eq(
            projection.as_ref(),
            output_message(messages[index].as_ref().unwrap())
        ));
    }
}

#[test]
fn checks_delivery_gaps_from_the_first_output_even_when_stderr_precedes_stdout() {
    let error = stderr("diagnostic", CommandOutputFormat::Plain);
    let out = stdout("# complete", 0);
    let messages = some(vec![error, gap("Lost output"), out, terminal()]);
    let result = project_command_output(&messages);
    assert!(std::ptr::eq(
        result[&0].as_ref(),
        output_message(messages[0].as_ref().unwrap())
    ));
    let out = messages[2].as_ref().unwrap();
    assert_eq!(*result[&2], literal(out));
    assert_eq!(output_message(out).format, CommandOutputFormat::Markdown);
}

#[test]
fn keeps_duplicate_stream_records_separate_and_literal_without_mutating_their_source() {
    let messages = some(vec![
        stdout("```text\nprefix", 0),
        stdout("# suffix", 14),
        terminal(),
    ]);
    let result = project_command_output(&messages);
    assert_eq!(result.keys().copied().collect::<Vec<_>>(), [0, 1]);
    for (index, projection) in &result {
        let original = messages[*index].as_ref().unwrap();
        assert_eq!(**projection, literal(original));
        assert_eq!(
            output_message(original).format,
            CommandOutputFormat::Markdown
        );
    }
}

#[test]
fn requires_a_unique_later_result_in_the_loaded_window() {
    let out = stdout("# heading", 0);
    for messages in [
        vec![out.clone()],
        vec![terminal(), out.clone()],
        vec![out.clone(), terminal(), terminal()],
    ] {
        let index = messages.iter().position(|message| *message == out).unwrap();
        let padded = some(messages);
        assert_eq!(
            project_command_output(&padded)[&index].format,
            CommandOutputFormat::Plain
        );
    }
}

#[test]
fn renders_a_partial_paged_tail_literally_even_with_a_complete_result() {
    for messages in [
        vec![stdout("# inside fence", 10)],
        vec![stdout("# inside fence", 10), terminal()],
    ] {
        let messages = some(messages);
        let result = project_command_output(&messages);
        assert_eq!(result.len(), 1);
        assert_eq!(*result[&0], literal(messages[0].as_ref().unwrap()));
    }
}

#[test]
fn uses_capture_completeness_rather_than_successful_exit() {
    let failed = ChatMessage::CommandResult(CommandResultMessage::new(
        AT.to_owned(),
        "command-1".to_owned(),
        outcome(
            CommandOutcomeKind::Failed,
            Some(7),
            CommandCapture::Complete,
        ),
    ));
    let messages = some(vec![stdout("# complete", 0), failed]);
    assert_eq!(
        project_command_output(&messages)[&0].format,
        CommandOutputFormat::Markdown
    );
}

#[test]
fn never_promotes_stderr_to_markdown() {
    let error = stderr("# diagnostic", CommandOutputFormat::Markdown);
    let messages = some(vec![error, terminal()]);
    assert_eq!(
        project_command_output(&messages)[&0].format,
        CommandOutputFormat::Plain
    );
}

#[test]
fn correlates_gaps_and_results_by_command_without_conflating_separate_commands() {
    let second = output(
        "command-2",
        CommandOutputChannel::Stdout,
        CommandOutputFormat::Markdown,
        "# second",
        0,
    );
    let second_result = ChatMessage::CommandResult(CommandResultMessage::new(
        AT.to_owned(),
        "command-2".to_owned(),
        outcome(
            CommandOutcomeKind::Finished,
            Some(0),
            CommandCapture::Complete,
        ),
    ));
    let messages = some(vec![
        stdout("# first", 0),
        gap("Lost output"),
        second,
        second_result,
        terminal(),
    ]);
    let result = project_command_output(&messages);
    assert_eq!(result[&0].format, CommandOutputFormat::Plain);
    assert!(std::ptr::eq(
        result[&2].as_ref(),
        output_message(messages[2].as_ref().unwrap())
    ));
}
