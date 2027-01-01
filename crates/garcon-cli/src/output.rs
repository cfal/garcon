pub mod atomic_document;
pub mod automation;
pub mod catalog;
pub mod shell_quote;
pub mod terminal;
pub mod terminal_receipt;
pub mod text_table;
pub mod ticket;
pub(crate) mod transcript_message;

use std::io::{self, IsTerminal, Write};

use garcon_contract::chat_command_contracts::SteerAcknowledgement;

use crate::output::terminal::{terminal_body, terminal_line};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncDelivery {
    NewTurn,
    Steer(Option<SteerAcknowledgement>),
}

impl AsyncDelivery {
    fn label(self) -> &'static str {
        match self {
            Self::NewTurn => "new-turn",
            Self::Steer(_) => "steer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmedStopOutcome {
    InterruptRequested,
    AlreadyIdle,
}

fn quiet_pipe(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

pub struct CliOutput<Stdout, Stderr> {
    stdout: Stdout,
    stderr: Stderr,
    stdout_is_tty: bool,
}

impl CliOutput<io::Stdout, io::Stderr> {
    pub fn for_process() -> Self {
        let stdout = io::stdout();
        let stdout_is_tty = stdout.is_terminal();
        Self::new(stdout, io::stderr(), stdout_is_tty)
    }
}

impl<Stdout: Write, Stderr: Write> CliOutput<Stdout, Stderr> {
    pub fn new(stdout: Stdout, stderr: Stderr, stdout_is_tty: bool) -> Self {
        Self {
            stdout,
            stderr,
            stdout_is_tty,
        }
    }

    pub fn accepted(&mut self, chat_id: &str, turn_id: &str) -> io::Result<()> {
        write!(
            self.stdout,
            "chat id: {}\nturn id: {}\n",
            terminal_line(chat_id),
            terminal_line(turn_id)
        )
    }

    pub fn completed(&mut self, text: &str) -> io::Result<()> {
        if !text.is_empty() {
            if self.stdout_is_tty {
                writeln!(self.stdout, "{}", terminal_body(text))?;
            } else {
                writeln!(self.stdout, "{text}")?;
            }
        }
        Ok(())
    }

    pub fn document(&mut self, content: &str) -> io::Result<()> {
        self.stdout.write_all(content.as_bytes())
    }

    pub fn source(&mut self, content: &str) -> io::Result<()> {
        if self.stdout_is_tty {
            self.result(&terminal_body(content))
        } else {
            quiet_pipe(self.document(content))
        }
    }

    pub fn result(&mut self, content: &str) -> io::Result<()> {
        quiet_pipe(writeln!(self.stdout, "{}", content.trim_end_matches('\n')))
    }

    pub fn sent(
        &mut self,
        chat_id: &str,
        delivery: AsyncDelivery,
        turn_id: &str,
    ) -> io::Result<()> {
        let label = delivery.label();
        write!(
            self.stdout,
            "chat id: {}\ndelivery: {label}\nturn id: {}\n",
            terminal_line(chat_id),
            terminal_line(turn_id)
        )?;
        if delivery == AsyncDelivery::Steer(Some(SteerAcknowledgement::Submitted)) {
            writeln!(self.stdout, "steering submitted, agent receipt unconfirmed")?;
        }
        Ok(())
    }

    pub fn stopped(&mut self, chat_id: &str, outcome: ConfirmedStopOutcome) -> io::Result<()> {
        let outcome = match outcome {
            ConfirmedStopOutcome::InterruptRequested => "interrupt-requested",
            ConfirmedStopOutcome::AlreadyIdle => "already-idle",
        };
        write!(
            self.stdout,
            "chat id: {}\nstop: {outcome}\n",
            terminal_line(chat_id)
        )
    }

    pub fn diagnostic(&mut self, message: &str) -> io::Result<()> {
        writeln!(self.stderr, "{}", terminal_body(message))
    }
}
