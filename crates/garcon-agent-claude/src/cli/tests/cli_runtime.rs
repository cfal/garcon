use super::fake_process::*;
use crate::{
    cli::ClaudeCli,
    cli_process_transport::{ClaudeProcessSignal, PROCESS_EXIT_GRACE, PROCESS_EXIT_TERM},
    runtime_state::CONVERSATION_RESET_FAILURE,
};
use serde_json::json;
use std::rc::Rc;

mod abort_timer;
mod lifecycle;
mod native_fork;
mod permission_mode;
mod protocol;
mod session;
mod session_file;
mod steering;

const SESSION: &str = "expected-session";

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

fn path_update() -> crate::runtime_types::ClaudeProjectPathUpdate {
    crate::runtime_types::ClaudeProjectPathUpdate {
        chat_id: CHAT_ID.into(),
        agent_session_id: Some(SESSION.into()),
    }
}
