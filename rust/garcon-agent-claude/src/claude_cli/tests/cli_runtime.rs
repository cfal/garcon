// Ports of the original's `cli-runtime.test.js`, one test per original title.

use super::fake_process::*;
use crate::{
    claude_cli::ClaudeCli,
    cli_process_transport::{ClaudeProcessSignal, PROCESS_EXIT_GRACE, PROCESS_EXIT_TERM},
    runtime_state::CONVERSATION_RESET_FAILURE,
};
use serde_json::json;
use std::rc::Rc;

mod abort_timer;
mod lifecycle;
mod protocol;
mod session;
mod steering;

const SESSION: &str = "expected-session";

/// A runtime over one fake process that answers `initialize` and `set_model` itself.
struct Fixture {
    spawner: Rc<Spawner>,
    fake: Rc<FakeClaude>,
    runtime: Rc<ClaudeCli>,
    logger: Rc<Recorder>,
}

fn fixture() -> Fixture {
    let spawner = Spawner::shared();
    let fake = FakeClaude::new();
    spawner.always(fake.clone());
    let logger = Rc::new(Recorder::default());
    let runtime = runtime(logger.clone());
    Fixture {
        spawner,
        fake,
        runtime,
        logger,
    }
}

/// The update the project-path titles prepare.
fn path_update() -> crate::runtime_types::ClaudeProjectPathUpdate {
    crate::runtime_types::ClaudeProjectPathUpdate {
        chat_id: CHAT_ID.into(),
        agent_session_id: Some(SESSION.into()),
        previous_project_path: "/tmp".into(),
        next_project_path: "/next".into(),
        native_path: Some("/config/projects/tmp/expected-session.jsonl".into()),
    }
}
