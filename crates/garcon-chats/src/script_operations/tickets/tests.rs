use std::{cell::Cell, path::Path, rc::Rc};

use garcon_contract::{
    ticket_commands::parse_markup_ticket_mutation_payload, ticket_query::parse_ticket_list_query,
};
use garcon_js::clock::SystemClock;
use garcon_stores::tickets::{contracts::markup_ticket_context, service::TicketServiceOptions};

use super::*;

const CHAT: &str = "1700000000000001";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";

fn source(ordinal: u64, call_index: u32) -> TicketOperationSource<'static> {
    TicketOperationSource {
        chat_id: CHAT,
        transcript_view_id: VIEW,
        ordinal,
        call_index,
    }
}

async fn open(path: &Path) -> TicketService {
    TicketService::open(
        path,
        TicketServiceOptions {
            chat_exists: Rc::new(|id| id == CHAT),
            on_invalidated: None,
            clock: Rc::new(SystemClock),
        },
    )
    .await
    .unwrap()
}

fn create(title: &str, project: Option<&str>) -> MarkupTicketMutationPayload {
    let mut raw = json!({"action":"create", "input":{"title":title}});
    if let Some(project) = project {
        raw["input"]["project"] = json!(project);
    }
    parse_markup_ticket_mutation_payload(&raw).unwrap()
}

async fn list(service: &TicketService) -> garcon_contract::tickets::TicketPage {
    let payload = TicketReadPayload::List {
        query: parse_ticket_list_query(&json!({})).unwrap(),
    };
    let result = read(
        service,
        CHAT,
        payload,
        TicketReadFormat::Script,
        &CancellationToken::new(),
        || Ok(()),
    )
    .await
    .unwrap();
    let ScriptCallResult::TicketList(page) = result else {
        panic!("expected a ticket list");
    };
    page
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_refs_replay_legacy_receipts_after_restart_before_project_io() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            let token = CancellationToken::new();
            let service = open(path).await;
            let payload = create("Synthetic ticket", None);
            let context = markup_ticket_context(
                service.store_id().to_owned(),
                TicketSource {
                    chat_id: CHAT.into(),
                    transcript_view_id: VIEW.into(),
                    ordinal: 3,
                },
                "sample-ref",
                &payload,
            )
            .unwrap();
            let mut prepared = serde_json::to_value(&payload).unwrap();
            prepared["input"]["project"] = json!("Synthetic project");
            let legacy = service
                .write_or_replay(
                    || Ok(parse_ticket_mutation_payload(&prepared)?),
                    context,
                    &token,
                    || Ok(()),
                )
                .await
                .unwrap();
            service.close().await;
            let service = open(path).await;
            let consumed = Cell::new(0);
            let replay = write(
                &service,
                source(19, 2),
                Some("sample-ref"),
                payload,
                &token,
                || Ok(()),
                || {
                    consumed.set(consumed.get() + 1);
                    Ok(())
                },
                async || panic!("receipt replay must not resolve a project"),
            )
            .await
            .unwrap();
            assert_eq!(replay, ticket_mutation_receipt(&legacy));
            assert_eq!(consumed.get(), 1);
            let conflict = write(
                &service,
                source(20, 0),
                Some("sample-ref"),
                create("Changed content", None),
                &token,
                || Ok(()),
                || Ok(()),
                async || panic!("receipt conflict must not resolve a project"),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                conflict,
                TicketOperationError::Refused {
                    code: ErrorCode::TICKET_REQUEST_CONFLICT,
                    ..
                }
            ));
            let page = list(&service).await;
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].project, "Synthetic project");
            assert_eq!(page.version.collection_revision, replay.collection_revision);
            service.close().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn no_ref_keys_distinguish_new_calls_and_preserve_the_original_receipt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let service = open(dir.path()).await;
            let token = CancellationToken::new();
            let run = async |ordinal, index, reference| {
                write(
                    &service,
                    source(ordinal, index),
                    reference,
                    create("Synthetic ticket", Some("Project")),
                    &token,
                    || Ok(()),
                    || Ok(()),
                    async || panic!("explicit project must not resolve"),
                )
                .await
                .unwrap()
            };
            let first = run(7, 0, None).await;
            assert_eq!(run(7, 0, None).await, first);
            assert_ne!(run(7, 1, None).await.ticket_id, first.ticket_id);
            assert_ne!(run(8, 0, None).await.ticket_id, first.ticket_id);
            assert_ne!(
                run(7, 0, Some("sample-ref")).await.ticket_id,
                first.ticket_id
            );
            assert_eq!(list(&service).await.items.len(), 4);
            service.close().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn revoked_origin_and_refused_final_admission_cannot_write_or_disclose() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let service = open(dir.path()).await;
            let token = CancellationToken::new();
            let current = Cell::new(true);
            let check = || {
                if current.get() {
                    Ok(())
                } else {
                    Err(abort_error())
                }
            };
            let result = write(
                &service,
                source(9, 0),
                Some("sample-ref"),
                create("Synthetic ticket", None),
                &token,
                check,
                || panic!("stale request must not consume permit"),
                async || {
                    current.set(false);
                    Ok("Project".into())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(
                result,
                TicketOperationError::Refused {
                    code: ErrorCode::REQUEST_CANCELLED,
                    ..
                }
            ));
            current.set(true);
            let result = write(
                &service,
                source(9, 0),
                Some("sample-ref"),
                create("Synthetic ticket", Some("Project")),
                &token,
                check,
                || Err(abort_error()),
                async || panic!("explicit project"),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                result,
                TicketOperationError::Refused {
                    code: ErrorCode::REQUEST_CANCELLED,
                    ..
                }
            ));
            assert!(list(&service).await.items.is_empty());
            let payload = TicketReadPayload::List {
                query: parse_ticket_list_query(&json!({})).unwrap(),
            };
            let result = read(
                &service,
                CHAT,
                payload,
                TicketReadFormat::Script,
                &token,
                || Err(abort_error()),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                result,
                TicketOperationError::Refused {
                    code: ErrorCode::REQUEST_CANCELLED,
                    ..
                }
            ));
            service.close().await;
        })
        .await;
}

#[test]
fn only_failure_after_admission_with_no_definite_domain_outcome_is_unknown() {
    use garcon_stores::tickets::errors::ticket_error;

    let error = || {
        ticket_error(
            ErrorCode::TICKET_STORAGE_UNAVAILABLE,
            "Synthetic storage failure.",
        )
        .into()
    };
    assert_eq!(
        write_failed(error(), true, Some("sample-ref")),
        TicketOperationError::Unknown {
            reference: Some("sample-ref".into()),
        }
    );
    assert!(matches!(
        write_failed(error(), false, None),
        TicketOperationError::Refused {
            code: ErrorCode::TICKET_STORAGE_UNAVAILABLE,
            ..
        }
    ));
    let error = ticket_error(
        ErrorCode::TICKET_REVISION_CONFLICT,
        "Synthetic revision conflict.",
    );
    assert!(matches!(
        write_failed(error.into(), true, None),
        TicketOperationError::Refused {
            code: ErrorCode::TICKET_REVISION_CONFLICT,
            ..
        }
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn storage_failure_after_admission_is_unknown_and_same_ref_recovers_without_duplicates() {
    use garcon_base::panic_containment::test_fault;
    use garcon_stores::fault_points::TICKETS_BEFORE_COMMIT;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = open(root.path()).await;
            let signal = CancellationToken::new();
            let run = async |service: &TicketService, ordinal| {
                write(
                    service,
                    source(ordinal, 0),
                    Some("stable-ref"),
                    create("Synthetic ticket", Some("Project")),
                    &signal,
                    || Ok(()),
                    || Ok(()),
                    async || panic!("explicit project"),
                )
                .await
            };
            let fault =
                test_fault::fail(TICKETS_BEFORE_COMMIT, &root.path().join("tickets.sqlite"));
            assert_eq!(
                run(&service, 20).await.unwrap_err(),
                TicketOperationError::Unknown {
                    reference: Some("stable-ref".into())
                },
            );
            service.close().await;
            drop(fault);

            let service = open(root.path()).await;
            assert!(list(&service).await.items.is_empty());
            let recovered = run(&service, 21).await.unwrap();
            assert_eq!(run(&service, 22).await.unwrap(), recovered);
            assert_eq!(list(&service).await.items.len(), 1);
            service.close().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn read_results_do_not_exceed_the_script_answer_budget() {
    use garcon_contract::script::{SCRIPT_MAX_VALUE_BYTES, script_fits_encoded};
    use garcon_contract::ticket_query::parse_ticket_read_query;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = open(root.path()).await;
            let signal = CancellationToken::new();
            let description = "\"".repeat(36 << 10);
            let payload = parse_markup_ticket_mutation_payload(&json!({
            "action":"create",
            "input":{"title":"Synthetic long record","project":"Project","description":description},
        })).unwrap();
            let result = write(
                &service,
                source(21, 0),
                None,
                payload,
                &signal,
                || Ok(()),
                || Ok(()),
                async || panic!("explicit project"),
            )
            .await
            .unwrap();
            let query = |include_description| TicketReadPayload::Read {
                query: parse_ticket_read_query(&json!({
                    "ticketId": result.ticket_id,
                    "includeDescription": include_description,
                }))
                .unwrap(),
            };
            assert!(matches!(
                read(
                    &service,
                    CHAT,
                    query(true),
                    TicketReadFormat::Script,
                    &signal,
                    || Ok(())
                )
                .await,
                Err(TicketOperationError::Refused {
                    code: ErrorCode::TICKET_RESULT_TOO_LARGE,
                    ..
                })
            ));
            let compact = read(
                &service,
                CHAT,
                query(false),
                TicketReadFormat::Script,
                &signal,
                || Ok(()),
            )
            .await
            .unwrap();
            assert!(script_fits_encoded(&compact, SCRIPT_MAX_VALUE_BYTES));
            let ScriptCallResult::TicketRead(detail) = compact else {
                panic!("expected a ticket detail")
            };
            assert_eq!(detail.ticket.id, result.ticket_id);
            assert!(detail.ticket.description.is_none());
            service.close().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn markup_pages_escaped_comments_while_script_keeps_the_full_json_page() {
    use garcon_contract::ticket_query::parse_ticket_read_query;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let service = open(root.path()).await;
            let signal = CancellationToken::new();
            let submit = async |ordinal, payload| {
                write(
                    &service,
                    source(ordinal, 0),
                    None,
                    payload,
                    &signal,
                    || Ok(()),
                    || Ok(()),
                    async || panic!("explicit project"),
                )
                .await
                .unwrap()
            };
            let ticket = submit(1, create("Budget", Some("Project"))).await;
            for ordinal in 2..=3 {
                let comment = parse_markup_ticket_mutation_payload(&json!({
                    "action":"comment", "ticketId":ticket.ticket_id, "body":"&".repeat(6000)
                }))
                .unwrap();
                submit(ordinal, comment).await;
            }
            let query = TicketReadPayload::Read {
                query: parse_ticket_read_query(&json!({
                    "ticketId":ticket.ticket_id, "commentLimit":2
                }))
                .unwrap(),
            };
            let page = async |format| {
                let result = read(&service, CHAT, query.clone(), format, &signal, || Ok(()))
                    .await
                    .unwrap();
                let ScriptCallResult::TicketRead(detail) = result else {
                    panic!("expected a ticket detail")
                };
                detail.comments
            };
            let script = page(TicketReadFormat::Script).await;
            assert_eq!(script.items.len(), 2);
            assert_eq!(script.next_before_sequence, None);
            let identity = json!({
                "command":"read", "ticketId":ticket.ticket_id,
                "requestViewId":VIEW, "requestOrdinal":4
            });
            let markup = page(TicketReadFormat::Markup { identity }).await;
            assert_eq!(markup.items, script.items[1..]);
            assert_eq!(markup.next_before_sequence, Some(2));
            service.close().await;
        })
        .await;
}
