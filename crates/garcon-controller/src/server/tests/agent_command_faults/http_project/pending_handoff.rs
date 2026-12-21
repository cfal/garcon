use std::{cell::Cell, rc::Rc, task::Poll};

use garcon_contract::{
    chat_command_contracts::{ProjectPathPatchRequest, ProjectPathPatchResponse},
    error_codes::ErrorCode,
};
use garcon_execution::{
    command_validation_error::CommandValidationError, session_commands::SessionCommands,
    types::ExecutionOperationResult,
};
use garcon_interface::domain_error::as_domain_error;

use super::*;

const MISSING: &str = "1111111111111112";

fn fenced_commands(fixture: &Fixture, pending: Rc<Cell<bool>>) -> Rc<SessionCommands> {
    let source = &fixture.controller.chats().execution.session_commands;
    Rc::new(SessionCommands {
        ownership_transfer_pending: Rc::new(move |_| pending.get()),
        support: source.support.clone(),
        queue: source.queue.clone(),
        ledger: source.ledger.clone(),
        directory: source.directory.clone(),
        catalog: source.catalog.clone(),
        endpoints: source.endpoints.clone(),
        transcripts: source.transcripts.clone(),
        tags: source.tags.clone(),
        new_id: source.new_id.clone(),
        deletion_guard: source.deletion_guard.clone(),
    })
}

async fn update_project(
    commands: &Rc<SessionCommands>,
    fixture: &Fixture,
    input: &Value,
) -> ExecutionOperationResult<ProjectPathPatchResponse> {
    let runtime = &fixture.controller.chats().execution.runtime;
    let request: ProjectPathPatchRequest = serde_json::from_value(input.clone()).unwrap();
    commands
        .update_project_path(request, runtime.registry.clone(), runtime.manager.clone())
        .await
}

fn assert_pending_refusal(error: &(dyn std::error::Error + 'static)) {
    let domain = as_domain_error(error).unwrap();
    assert_eq!(domain.code, ErrorCode::OWNERSHIP_TRANSFER_PENDING);
    assert_eq!(
        domain.message,
        "This chat is completing an agent handoff. Try again shortly."
    );
    assert_eq!(domain.status, 409);
    assert!(domain.retryable);
}

fn assert_unchanged(fixture: &Fixture, expected: &str) {
    assert!(fixture.provider.prepared_project_paths.borrow().is_empty());
    assert_eq!(
        fixture
            .controller
            .chats()
            .registry()
            .get_chat(CHAT)
            .unwrap()
            .project_path,
        expected
    );
}

#[tokio::test]
async fn refuses_a_pending_handoff_before_waiting_for_the_chat_lock_without_effects() {
    with_project(true, async |fixture, previous, next, input| {
        let pending = Rc::new(Cell::new(true));
        let commands = fenced_commands(fixture, pending.clone());
        let update = update_project(&commands, fixture, &input);
        tokio::pin!(update);
        let polled = commands
            .support
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{CHAT}"),
                || async { futures::poll!(update.as_mut()) },
                None,
            )
            .await
            .unwrap();
        let Poll::Ready(result) = polled else {
            panic!("project path update waited for the chat lock of a pending handoff");
        };
        assert_pending_refusal(result.unwrap_err().as_ref());
        assert_unchanged(fixture, previous);
        let mut unchanged = input.clone();
        unchanged["projectPath"] = json!(previous);
        let error = update_project(&commands, fixture, &unchanged)
            .await
            .unwrap_err();
        assert_pending_refusal(error.as_ref());
        assert_unchanged(fixture, previous);
        pending.set(false);
        update_project(&commands, fixture, &input).await.unwrap();
        assert_eq!(
            fixture
                .controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .project_path,
            next
        );
        assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn refuses_a_handoff_decided_while_the_update_waits_for_the_chat_lock_and_accepts_the_edit_after_discharge()
 {
    with_project(true, async |fixture, previous, next, input| {
        let pending = Rc::new(Cell::new(false));
        let commands = fenced_commands(fixture, pending.clone());
        let update = update_project(&commands, fixture, &input);
        tokio::pin!(update);
        commands
            .support
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{CHAT}"),
                || async {
                    assert!(futures::poll!(update.as_mut()).is_pending());
                    assert!(fixture.provider.prepared_project_paths.borrow().is_empty());
                    pending.set(true);
                },
                None,
            )
            .await
            .unwrap();
        assert_pending_refusal(update.await.unwrap_err().as_ref());
        assert_unchanged(fixture, previous);
        pending.set(false);
        update_project(&commands, fixture, &input).await.unwrap();
        assert_eq!(
            fixture
                .controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .project_path,
            next
        );
        assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn refuses_current_chat_edits_ahead_of_stale_checks_and_validation_while_a_handoff_is_pending()
 {
    with_project(false, async |fixture, previous, _, input| {
        let pending = fenced_commands(fixture, Rc::new(Cell::new(true)));
        let mut stale = input.clone();
        stale["expectedAgentOwnershipEpoch"] = json!("superseded-epoch");
        let mut relocated = input.clone();
        relocated["expectedProjectPath"] = json!("/relocated");
        let mut unchanged = input.clone();
        unchanged["projectPath"] = json!(previous);
        for request in [&input, &stale, &relocated, &unchanged] {
            let error = update_project(&pending, fixture, request)
                .await
                .unwrap_err();
            assert_pending_refusal(error.as_ref());
        }
        assert_unchanged(fixture, previous);
        let admitted = fenced_commands(fixture, Rc::new(Cell::new(false)));
        let error = update_project(&admitted, fixture, &unchanged)
            .await
            .unwrap_err();
        let error = error.downcast_ref::<CommandValidationError>().unwrap();
        assert_eq!(error.code, ErrorCode::PROJECT_PATH_UPDATE_UNSUPPORTED);
        assert_eq!(error.status, 422);
        assert!(!error.retryable);
        assert_unchanged(fixture, previous);
    })
    .await;
}

#[tokio::test]
async fn preserves_the_missing_chat_response_while_a_handoff_is_pending() {
    with_project(true, async |fixture, _, _, input| {
        let mut missing = input.clone();
        missing["chatId"] = json!(MISSING);
        for pending in [false, true] {
            let commands = fenced_commands(fixture, Rc::new(Cell::new(pending)));
            let error = update_project(&commands, fixture, &missing)
                .await
                .unwrap_err();
            let error = error.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(error.code, ErrorCode::SESSION_NOT_FOUND);
            assert_eq!(error.message, "Session not found");
            assert_eq!(error.status, 404);
            assert!(!error.retryable);
        }
        assert!(fixture.provider.prepared_project_paths.borrow().is_empty());
    })
    .await;
}
