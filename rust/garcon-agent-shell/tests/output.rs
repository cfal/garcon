use garcon_agent_shell::output::{COMMAND_OUTPUT_BYTES, CommandOutputTail};
use garcon_contract::chat_types::{
    CommandOutputChannel, CommandOutputFormat, CommandOutputMessage,
};
use garcon_js::utf16;

fn output(
    channel: CommandOutputChannel,
    content: String,
    offset: usize,
    format: CommandOutputFormat,
) -> CommandOutputMessage {
    CommandOutputMessage {
        timestamp: "2026-01-01T00:00:00.000Z".to_owned(),
        command_id: "synthetic-command".to_owned(),
        channel,
        format,
        content,
        context: None,
        offset: offset as u64,
    }
}

#[test]
fn bounds_both_streams_together_and_groups_the_retained_tail_without_changing_offsets() {
    let mut tail = CommandOutputTail::default();
    tail.append(output(
        CommandOutputChannel::Stdout,
        "x".repeat(COMMAND_OUTPUT_BYTES),
        0,
        CommandOutputFormat::Markdown,
    ));
    tail.append(output(
        CommandOutputChannel::Stderr,
        "diagnostic".to_owned(),
        0,
        CommandOutputFormat::Plain,
    ));
    tail.append(output(
        CommandOutputChannel::Stdout,
        "end".to_owned(),
        COMMAND_OUTPUT_BYTES,
        CommandOutputFormat::Markdown,
    ));
    assert!(tail.truncated);
    let rows = tail.messages();
    assert_eq!(
        rows.iter().map(|row| row.channel).collect::<Vec<_>>(),
        [CommandOutputChannel::Stdout, CommandOutputChannel::Stderr]
    );
    assert_eq!(rows[0].offset, 13);
    assert_eq!(rows[0].format, CommandOutputFormat::Plain);
    assert_eq!(
        rows.iter().map(|row| row.content.len()).sum::<usize>(),
        COMMAND_OUTPUT_BYTES
    );
}

#[test]
fn never_splits_a_utf8_code_point_and_counts_offsets_in_utf16_units() {
    let mut tail = CommandOutputTail::default();
    let content = format!("{}x", "\u{1f600}".repeat(COMMAND_OUTPUT_BYTES));
    tail.append(output(
        CommandOutputChannel::Stdout,
        content.clone(),
        0,
        CommandOutputFormat::Plain,
    ));
    let rows = tail.messages();
    assert!(tail.truncated);
    assert_eq!(
        rows[0].content,
        format!("{}x", "\u{1f600}".repeat((COMMAND_OUTPUT_BYTES - 1) / 4))
    );
    assert_eq!(
        rows[0].offset as usize + utf16::len(&rows[0].content),
        utf16::len(&content)
    );
}
