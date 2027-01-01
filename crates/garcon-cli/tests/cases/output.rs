use garcon_cases::{CaseError, replay, text, unknown};
use garcon_cli::output::{
    AsyncDelivery, CliOutput, ConfirmedStopOutcome,
    terminal::{terminal_body, terminal_line},
    text_table::format_text_table,
};
use garcon_contract::chat_command_contracts::SteerAcknowledgement;
use serde_json::json;

#[test]
fn terminal_controls_match_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/terminal-output"),
        |function, args| {
            let value = text(function, args.first())?.expect("recorded text");
            match function {
                "terminalLine" => Ok(json!(terminal_line(value))),
                "terminalBody" => Ok(json!(terminal_body(value))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}

#[test]
fn text_tables_match_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/text-table"),
        |function, args| {
            if function != "formatTextTable" {
                return Err(CaseError::unhandled(function));
            }
            let headers: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned())
                    .expect("recorded headers");
            let rows: Vec<Vec<String>> =
                serde_json::from_value(unknown(function, args.get(1))?.into_owned())
                    .expect("recorded rows");
            Ok(json!(format_text_table(&headers, &rows)))
        },
    );
}

#[test]
fn writes_the_stable_turn_delivery_and_stop_blocks() {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
    let chat_id = "1785337200123456";
    output.accepted(chat_id, "turn-1").unwrap();
    output.completed("").unwrap();
    output.completed("First\n\nSecond").unwrap();
    output
        .sent(chat_id, AsyncDelivery::NewTurn, "turn-2")
        .unwrap();
    output
        .sent(
            chat_id,
            AsyncDelivery::Steer(Some(SteerAcknowledgement::Submitted)),
            "turn-active",
        )
        .unwrap();
    output
        .stopped(chat_id, ConfirmedStopOutcome::InterruptRequested)
        .unwrap();
    output
        .stopped(chat_id, ConfirmedStopOutcome::AlreadyIdle)
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&stdout).unwrap(),
        concat!(
            "chat id: 1785337200123456\nturn id: turn-1\nFirst\n\nSecond\n",
            "chat id: 1785337200123456\ndelivery: new-turn\nturn id: turn-2\n",
            "chat id: 1785337200123456\ndelivery: steer\nturn id: turn-active\n",
            "steering submitted, agent receipt unconfirmed\n",
            "chat id: 1785337200123456\nstop: interrupt-requested\n",
            "chat id: 1785337200123456\nstop: already-idle\n",
        )
    );
    assert!(stderr.is_empty());
}

#[test]
fn confirmed_and_absent_steer_receipts_keep_the_plain_delivery_block() {
    for acknowledgement in [Some(SteerAcknowledgement::Confirmed), None] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        CliOutput::new(&mut stdout, &mut stderr, false)
            .sent(
                "1785337200123456",
                AsyncDelivery::Steer(acknowledgement),
                "turn-active",
            )
            .unwrap();
        assert_eq!(
            stdout,
            b"chat id: 1785337200123456\ndelivery: steer\nturn id: turn-active\n"
        );
        assert!(stderr.is_empty());
    }
}

#[test]
fn tty_sanitizes_final_text_but_not_machine_output_or_documents() {
    for tty in [false, true] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut output = CliOutput::new(&mut stdout, &mut stderr, tty);
        output.completed("\u{1b}First\n\tSecond").unwrap();
        output.document("# Transcript\n\n\u{1b}Second\n").unwrap();
        output.source("\u{1b}Source\n").unwrap();
        output.result("AGENT\n---\n\n").unwrap();
        output.diagnostic("submission: \u{1b}unavailable").unwrap();
        let final_prefix = if tty { "\\u001b" } else { "\u{1b}" };
        assert_eq!(
            std::str::from_utf8(&stdout).unwrap(),
            format!(
                "{final_prefix}First\n\tSecond\n# Transcript\n\n\u{1b}Second\n{final_prefix}Source\nAGENT\n---\n"
            )
        );
        assert_eq!(&stderr, b"submission: \\u001bunavailable\n");
    }
}

#[test]
fn closed_output_pipe_finishes_quietly() {
    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut output = CliOutput::new(Closed, std::io::sink(), false);
    output.result("ALIAS AUTOMATIC TITLE ABOUT").unwrap();
    output.source("First line\nSecond line").unwrap();
}
