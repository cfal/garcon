pub mod execution;
pub mod request;
pub mod runtime;
#[cfg(all(test, unix))]
mod tests;

use std::rc::Rc;

use garcon_interface::{resources::ExecutorResult, services::AgentSteerResult};
use serde_json::Value;

use self::{
    request::{CliResumeRequest, CliStartRequest, CliStartedSession},
    runtime::{CliSession, CliTurn, CliTurnRuntime},
};
use crate::{
    execution::runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget},
    lifecycle::command_runner::CommandDiagnostics,
};

pub enum TurnEnd<'a> {
    Completed,
    Failed(&'a str),
    Aborted,
    Retired,
    SourceRetired,
    ReaderFailed(&'a str),
    ProcessExited(i32),
}

#[expect(
    async_fn_in_trait,
    reason = "dispatch is static and the runtime is single-threaded, so callers need no Send bound"
)]
pub trait CliTurnProtocol: Sized + 'static {
    type Turn;

    const DIAGNOSTICS: &'static CommandDiagnostics;
    const MISSING_STDOUT: &'static str;

    async fn start_session(
        runtime: &CliTurnRuntime<Self>,
        request: CliStartRequest,
    ) -> ExecutorResult<CliStartedSession>;

    async fn run_turn(
        runtime: &CliTurnRuntime<Self>,
        request: CliResumeRequest,
    ) -> ExecutorResult<()>;

    async fn route(
        runtime: &CliTurnRuntime<Self>,
        session: &Rc<CliSession<Self>>,
        turn: &Rc<CliTurn<Self>>,
        frame: &Value,
    ) -> ExecutorResult<()>;

    fn exited_before_end(code: i32) -> String;

    fn turn_ended(_runtime: &CliTurnRuntime<Self>, _turn: &CliTurn<Self>, _end: TurnEnd<'_>) {}

    async fn drained(&self) {}
}

#[expect(
    async_fn_in_trait,
    reason = "dispatch is static and the runtime is single-threaded, so callers need no Send bound"
)]
pub trait CliTurnSteering: CliTurnProtocol {
    fn capture_steer_target(
        runtime: &CliTurnRuntime<Self>,
        agent_session_id: &str,
    ) -> Option<RuntimeSteerTarget>;

    async fn steer(
        runtime: &CliTurnRuntime<Self>,
        request: RuntimeSteerRequest,
    ) -> ExecutorResult<AgentSteerResult>;
}
