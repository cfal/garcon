use std::{path::Path, rc::Rc};

use garcon_contract::{
    ticket_query::{parse_ticket_history_query, parse_ticket_read_query},
    tickets::TicketPrincipalMode,
};
use garcon_js::clock::SystemClock;
use garcon_stores::tickets::service::TicketServiceOptions;

use super::*;

const RUN: &str = "run-00000000000000000000000000000001";

fn identity<'a>(store: &'a str, operation: &'a str) -> WorkflowTicketIdentity<'a> {
    WorkflowTicketIdentity {
        run_id: RUN,
        operation_id: operation,
        attempt: 1,
        expected_store_id: store,
    }
}

fn create(title: &str) -> TicketMutationPayload {
    parse_ticket_mutation_payload(&json!({
        "action": "create", "input": {"title": title, "project": "Sample project"},
    }))
    .unwrap()
}

async fn open(path: &Path) -> TicketService {
    TicketService::open(
        path,
        TicketServiceOptions {
            chat_exists: Rc::new(|_| false),
            commands_enabled: Rc::new(|| false),
            on_invalidated: None,
            clock: Rc::new(SystemClock),
        },
    )
    .await
    .unwrap()
}

#[test]
fn only_recorded_browser_principals_can_make_a_workflow_ticket_caller() {
    assert!(WorkflowTicketCaller::from_confirmed_actor("browser:local", None).is_ok());
    assert!(WorkflowTicketCaller::from_confirmed_actor("account:sample", Some("Sample")).is_ok());
    for (actor, username) in [
        ("executor:local", Some("Sample")),
        ("account:", Some("Sample")),
        ("account:sample", None),
        ("browser:local", Some("Sample")),
        ("account:sample", Some(" Sample")),
    ] {
        assert!(WorkflowTicketCaller::from_confirmed_actor(actor, username).is_err());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn workflow_writes_replay_after_restart_with_browser_and_workflow_attribution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let service = open(dir.path()).await;
            let token = CancellationToken::new();
            let local = WorkflowTicketCaller::from_confirmed_actor("browser:local", None).unwrap();
            let account =
                WorkflowTicketCaller::from_confirmed_actor("account:stable-key", Some("Sample"))
                    .unwrap();
            let store_id = service.store_id().to_owned();
            let receipt = write(
                &service, &local, identity(&store_id, "op/create"), create("Sample ticket"),
                &token, || Ok(()),
            ).await.unwrap();
            let comment = parse_ticket_mutation_payload(&json!({
                "action": "comment", "ticketId": receipt.ticket_id, "body": "Example note",
            })).unwrap();
            let added = write(
                &service, &account, identity(&store_id, "op/comment"), comment.clone(),
                &token, || Ok(()),
            ).await.unwrap();
            service.close().await;

            let service = open(dir.path()).await;
            let renamed = WorkflowTicketCaller::from_confirmed_actor(
                "account:stable-key", Some("Renamed sample"),
            ).unwrap();
            let replay = write(
                &service, &renamed, identity(&store_id, "op/comment"), comment.clone(),
                &token, || Ok(()),
            ).await.unwrap();
            assert_eq!(replay, added);
            let different = WorkflowTicketCaller::from_confirmed_actor(
                "account:different-key", Some("Sample"),
            ).unwrap();
            let conflict = write(
                &service, &different, identity(&store_id, "op/comment"), comment,
                &token, || Ok(()),
            ).await.unwrap_err();
            assert!(matches!(conflict, TicketOperationError::Refused {
                code: ErrorCode::TICKET_REQUEST_CONFLICT, ..
            }));
            let query = parse_ticket_read_query(&json!({"ticketId": receipt.ticket_id})).unwrap();
            let TicketResultData::Read(detail) = read(
                &service, &renamed, TicketReadPayload::Read { query: query.clone() }, &token, || Ok(()),
            ).await.unwrap() else { panic!("expected ticket detail"); };
            assert_eq!(detail.ticket.created_by, TicketActor::User {
                username: "local".into(), principal_mode: TicketPrincipalMode::Local,
                declared_chat_id: None, workflow_run_id: Some(RUN.into()),
            });
            assert_eq!(detail.comments.items.len(), 1);
            let comment = &detail.comments.items[0];
            assert!(comment.can_edit);
            assert_eq!(comment.comment.author, TicketActor::User {
                username: "Sample".into(), principal_mode: TicketPrincipalMode::Authenticated,
                declared_chat_id: None, workflow_run_id: Some(RUN.into()),
            });
            let TicketResultData::Read(other) = read(
                &service, &different, TicketReadPayload::Read { query }, &token, || Ok(()),
            ).await.unwrap() else { panic!("expected ticket detail"); };
            assert!(!other.comments.items[0].can_edit);
            let edit = parse_ticket_mutation_payload(&json!({
                "action": "comment-edit", "ticketId": receipt.ticket_id,
                "commentId": comment.comment.id, "expectedRevision": comment.comment.revision,
                "body": "Updated example note",
            })).unwrap();
            let forbidden = write(
                &service, &different, identity(&store_id, "op/edit"), edit.clone(),
                &token, || Ok(()),
            ).await.unwrap_err();
            assert!(matches!(forbidden, TicketOperationError::Refused {
                code: ErrorCode::TICKET_FORBIDDEN, ..
            }));
            write(&service, &renamed, identity(&store_id, "op/edit"), edit, &token, || Ok(()))
                .await.unwrap();
            let query = parse_ticket_history_query(&json!({"ticketId": receipt.ticket_id})).unwrap();
            let TicketResultData::History(history) = read(
                &service, &account, TicketReadPayload::History { query }, &token, || Ok(()),
            ).await.unwrap() else { panic!("expected ticket history"); };
            assert!(history.items.iter().all(|activity| {
                matches!(&activity.base.actor, TicketActor::User { workflow_run_id: Some(id), .. } if id == RUN)
                    && activity.base.source.is_none()
            }));
            assert_eq!(history.items.len(), 3);
            service.close().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn workflow_write_requires_pinned_store_and_rechecks_authority_at_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let service = open(dir.path()).await;
            let token = CancellationToken::new();
            let caller = WorkflowTicketCaller::from_confirmed_actor("browser:local", None).unwrap();
            let stale = write(
                &service,
                &caller,
                identity("changed-store", "op/create"),
                create("Sample"),
                &token,
                || panic!("a changed store must not reach admission"),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                stale,
                TicketOperationError::Refused {
                    code: ErrorCode::TICKET_STORE_CHANGED,
                    ..
                }
            ));
            let admitted = Cell::new(0);
            let denied = write(
                &service,
                &caller,
                identity(service.store_id(), "op/create"),
                create("Sample"),
                &token,
                || {
                    admitted.set(admitted.get() + 1);
                    Err(garcon_base::errors::abort_error())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(
                denied,
                TicketOperationError::Refused {
                    code: ErrorCode::REQUEST_CANCELLED,
                    ..
                }
            ));
            assert_eq!(admitted.get(), 1);
            let accepted = write(
                &service,
                &caller,
                identity(service.store_id(), "op/create"),
                create("Sample"),
                &token,
                || Ok(()),
            )
            .await
            .unwrap();
            assert_eq!(accepted.ticket_id, "G-1");
            assert_eq!(accepted.collection_revision, 1);
            service.close().await;
        })
        .await;
}
