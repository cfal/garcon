use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use garcon_base::ticket_error::TicketDomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    garcon_ticket_result::TicketResultData,
    ticket_commands::{
        HttpTicketMutationRequest, TicketReadPayload, parse_http_ticket_mutation_request,
    },
    ticket_query::{parse_ticket_list_query, parse_ticket_read_query},
    tickets::{
        TICKET_LIMITS, Ticket, TicketActor, TicketOwner, TicketPrincipalMode, TicketStatus,
        TicketWriteResult,
    },
};
use garcon_js::clock::ManualClock;
use garcon_stores::{
    private_sqlite::configure_durable_sqlite,
    tickets::{
        Facet,
        contracts::{
            TicketAuthority, TicketCaller, TicketPrincipal, derive_ticket_caller,
            ticket_authority_key, ticket_fingerprint,
        },
        service::TicketServiceOptions,
        store::{TicketStore, TicketStoreOptions},
    },
};
#[path = "support/ticket_records.rs"]
mod ticket_records;
#[path = "support/ticket_service.rs"]
mod ticket_service;
use ticket_service::TestTicketService as TicketService;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn caller(from_chat: Option<&str>) -> TicketCaller {
    derive_ticket_caller(
        TicketPrincipal::Authenticated {
            key: "fixture-owner",
            username: "fixture-user",
        },
        from_chat,
    )
    .unwrap()
}

fn options() -> TicketServiceOptions {
    TicketServiceOptions {
        chat_exists: Rc::new(|_| false),
        commands_enabled: Rc::new(|| true),
        on_invalidated: None,
        clock: Rc::new(ManualClock::new(1_735_776_000_000)),
    }
}

fn service(path: &Path) -> TicketService {
    TicketService::new(path, TicketStoreOptions::default(), options())
}

fn request(
    store_id: &str,
    number: u64,
    payload: Value,
    from_chat: Option<&str>,
) -> HttpTicketMutationRequest {
    let mut value = json!({"requestId":format!("00000000-0000-4000-8000-{number:012}"), "expectedStoreId":store_id,"payload":payload});
    if let Some(id) = from_chat {
        value["fromChatId"] = json!(id);
    }
    parse_http_ticket_mutation_request(&value).unwrap()
}

fn create_payload() -> Value {
    json!({"action":"create","input":{"title":"Fixture","project":"project"}})
}

fn write(service: &TicketService, number: u64, payload: Value) -> TicketWriteResult {
    service
        .execute_http(
            request(service.store_id(), number, payload, None),
            caller(None),
            &CancellationToken::new(),
        )
        .unwrap()
}

fn code(error: Box<dyn std::error::Error>) -> ErrorCode {
    error
        .downcast_ref::<TicketDomainError>()
        .unwrap()
        .code
        .into()
}

#[tokio::test]
async fn queued_writes_return_their_own_receipts_and_publish_in_commit_order() {
    use garcon_stores::tickets::service::TicketService;
    use std::{future::poll_fn, task::Poll};

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let bound = Duration::from_secs(10);
            let (entered, held) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let entered = Cell::new(Some(entered));
            let revisions = Rc::new(RefCell::new(Vec::new()));
            let tickets = TicketService::open(
                root.path(),
                TicketStoreOptions {
                    before_commit: Some(Box::new(move || {
                        if let Some(entered) = entered.take() {
                            entered.send(()).unwrap();
                            released.recv_timeout(bound)?;
                        }
                        Ok(())
                    })),
                    ..Default::default()
                },
                TicketServiceOptions {
                    on_invalidated: Some(Rc::new({
                        let revisions = revisions.clone();
                        move |revision| {
                            revisions.borrow_mut().push(revision);
                            Ok(())
                        }
                    })),
                    ..options()
                },
            )
            .await
            .unwrap();
            let token = CancellationToken::new();
            let first = request(tickets.store_id(), 1, create_payload(), None);
            let later = request(
                tickets.store_id(),
                2,
                json!({
                    "action": "update", "ticketId": "G-1", "expectedRevision": 1,
                    "patch": {"title": "Later title"},
                }),
                None,
            );
            let mut first =
                std::pin::pin!(tickets.execute_http(first, caller(None), &token, || Ok(())));
            poll_fn(|cx| {
                assert!(first.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            tokio::time::timeout(bound, held).await.unwrap().unwrap();
            let mut later =
                std::pin::pin!(tickets.execute_http(later, caller(None), &token, || Ok(())));
            poll_fn(|cx| {
                assert!(later.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            assert!(revisions.borrow().is_empty());
            release.send(()).unwrap();
            let later = tokio::time::timeout(bound, later).await.unwrap().unwrap();
            assert_eq!(later.ticket.title, "Later title");
            let first = tokio::time::timeout(bound, first).await.unwrap().unwrap();
            assert_eq!(first.ticket.title, "Fixture");
            assert_eq!(first.version.collection_revision, 1);
            assert_eq!(*revisions.borrow(), [1, 2]);
            tickets.close().await;
        })
        .await;
}

#[test]
fn rejects_incompatible_principal_text_before_it_can_poison_durable_ticket_records() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let snapshot = database_bytes(root.path());
    for username in [
        "alice\nadmin",
        "alice\0admin",
        "alice\u{0085}admin",
        &"a".repeat(257),
        " alice ",
    ] {
        let principal = TicketPrincipal::Authenticated {
            key: username,
            username,
        };
        assert_eq!(
            code(derive_ticket_caller(principal, None).err().unwrap()),
            ErrorCode::TICKET_VALIDATION_FAILED
        );
        let caller = TicketCaller {
            actor: TicketActor::User {
                username: username.into(),
                principal_mode: TicketPrincipalMode::Authenticated,
                declared_chat_id: None,
            },
            authority: TicketAuthority::Principal {
                mode: "authenticated",
                key: username.into(),
            },
            owner: TicketOwner::User {
                owner_key: username.into(),
            },
        };
        let error = tickets
            .execute_http(
                request(tickets.store_id(), 1, create_payload(), None),
                caller,
                &CancellationToken::new(),
            )
            .unwrap_err();
        assert_eq!(code(error), ErrorCode::TICKET_VALIDATION_FAILED);
        assert!(tickets.list(&json!({})).unwrap().items.is_empty());
        assert_eq!(database_bytes(root.path()), snapshot);
    }
    tickets.close();
    assert_eq!(
        write(&service(root.path()), 1, create_payload()).ticket.id,
        "G-1"
    );
}

#[test]
fn preserves_valid_unicode_principal_identity_through_retry_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let name = "\u{4f5c}\u{8005}:one";
    let caller = derive_ticket_caller(
        TicketPrincipal::Authenticated {
            key: name,
            username: name,
        },
        None,
    )
    .unwrap();
    let request = request(tickets.store_id(), 1, create_payload(), None);
    let signal = CancellationToken::new();
    let result = tickets
        .execute_http(request.clone(), caller.clone(), &signal)
        .unwrap();
    tickets.close();
    let reopened = service(root.path());
    assert_eq!(
        reopened.execute_http(request, caller, &signal).unwrap(),
        result
    );
    assert_eq!(
        serde_json::to_value(&reopened.list(&json!({})).unwrap().items[0].created_by).unwrap()["username"],
        name
    );
}

#[test]
fn fingerprints_retain_the_exact_original_parser_preimage_across_renames() {
    use garcon_contract::ticket_commands::parse_ticket_mutation_payload;
    let payload = parse_ticket_mutation_payload(&json!({"action":"create","input":{
        "title":"Synthetic ticket","project":"Project","assignee":{"kind":"user","ownerKey":"owner-before"},
    }})).unwrap();
    let author = |username, chat| {
        derive_ticket_caller(
            TicketPrincipal::Authenticated {
                key: "owner-before",
                username,
            },
            chat,
        )
        .unwrap()
    };
    let expected = "d08956bf60a8a3882a362cfecc84409d4c0c84dd856036ca31f132f414892a45";
    for username in ["owner-before", "owner-after"] {
        assert_eq!(
            ticket_fingerprint(&payload, &author(username, None)).unwrap(),
            expected
        );
    }
    assert_ne!(
        ticket_fingerprint(&payload, &author("owner-before", Some("1000000000000001"))).unwrap(),
        expected
    );
}

#[test]
fn old_ownership_cached_results_history_and_comment_authority_survive_repeated_rename_without_writes_on_read()
 {
    const TABLES: [(&str, &str); 3] = [
        ("tickets", "payload_json"),
        ("ticket_activity", "payload_json"),
        ("ticket_operations", "result_json"),
    ];
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let owner = |username| {
        derive_ticket_caller(
            TicketPrincipal::Authenticated {
                key: "owner-before",
                username,
            },
            None,
        )
        .unwrap()
    };
    let before = owner("owner-before");
    let send = |tickets: &TicketService, request, author: &TicketCaller| {
        tickets.execute_http(request, author.clone(), &CancellationToken::new())
    };
    let create_payload = json!({"action":"create","input":{"title":"Synthetic ticket","project":"Project",
        "assignee":before.owner}});
    let create = request(tickets.store_id(), 1, create_payload.clone(), None);
    let original = send(&tickets, create.clone(), &before).unwrap();
    let id = &original.ticket.id;
    let comment = send(
        &tickets,
        request(
            tickets.store_id(),
            2,
            json!({
                "action":"comment","ticketId":id,"body":"Synthetic comment"
            }),
            None,
        ),
        &before,
    )
    .unwrap()
    .comment
    .unwrap();
    let other = send(&tickets, request(tickets.store_id(), 3, json!({
        "action":"create","input":{"title":"Related","project":"Project","assignee":before.owner}
    }), None), &before).unwrap();
    let link = request(
        tickets.store_id(),
        4,
        json!({"action":"link","ticketId":id,"expectedRevision":1,
        "targetId":other.ticket.id,"targetRevision":1,"kind":"related"}),
        None,
    );
    let linked = send(&tickets, link.clone(), &before).unwrap();
    edit_stored_payloads(root.path(), &TABLES, |payload| {
        payload.replace(r#""ownerKey":"#, r#""username":"#)
    });
    let snapshot = || {
        TicketStore::open(root.path(), TicketStoreOptions::default())
            .unwrap()
            .read(|database| {
                let mut payloads = Vec::new();
                for (table, column) in TABLES {
                    payloads.push(
                        database
                            .prepare(&format!("SELECT {column} FROM {table} ORDER BY rowid"))?
                            .query_map([], |row| row.get::<_, String>(0))?
                            .collect::<rusqlite::Result<Vec<_>>>()?,
                    );
                }
                Ok(payloads)
            })
            .unwrap()
    };
    let stored = snapshot();
    tickets.close();
    let tickets = service(root.path());

    let mut legacy = json!({"requestId":create.request_id,"expectedStoreId":tickets.store_id(),"payload":create_payload});
    legacy["payload"]["input"]["assignee"] = json!({"kind":"user","username":"owner-before"});
    let normalized =
        garcon_contract::ticket_stored::normalize_stored_ticket_request(&legacy).unwrap();
    let replay = parse_http_ticket_mutation_request(normalized.as_value()).unwrap();
    for username in ["owner-middle", "owner-after"] {
        let after = owner(username);
        assert_eq!(send(&tickets, replay.clone(), &after).unwrap(), original);
        assert_eq!(send(&tickets, link.clone(), &after).unwrap(), linked);
        let detail = tickets
            .read(&json!({"ticketId":id}), &after.authority)
            .unwrap();
        assert_eq!(detail.ticket.assignee, Some(before.owner.clone()));
        assert!(detail.comments.items[0].can_edit);
        assert_eq!(
            serde_json::to_value(&detail.comments.items[0].comment.author).unwrap()["username"],
            "owner-before"
        );
        let first = tickets
            .history(&json!({"ticketId":id}))
            .unwrap()
            .items
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(
            serde_json::to_value(first).unwrap()["ticket"]["assignee"],
            json!(before.owner)
        );
        assert_eq!(
            tickets
                .list(&json!({"assignee":before.owner}))
                .unwrap()
                .items
                .len(),
            2
        );
        assert_eq!(snapshot(), stored);
    }

    let after = owner("owner-after");
    let edited = send(
        &tickets,
        request(
            tickets.store_id(),
            5,
            json!({"action":"comment-edit","ticketId":id,
        "commentId":comment.id,"expectedRevision":1,"body":"Edited"}),
            None,
        ),
        &after,
    )
    .unwrap()
    .comment
    .unwrap();
    assert_eq!(edited.author, comment.author);
    let mut changed_payload = legacy["payload"].clone();
    changed_payload["input"]["title"] = json!("Changed");
    changed_payload["input"]["assignee"] = json!(before.owner);
    let conflict = send(
        &tickets,
        request(tickets.store_id(), 1, changed_payload, None),
        &after,
    )
    .unwrap_err();
    assert!(conflict.to_string().contains("already used"));
    let refusal = send(
        &tickets,
        request(
            tickets.store_id(),
            6,
            json!({"action":"update","ticketId":id,
        "expectedRevision":2,"patch":{"assignee":{"kind":"user","ownerKey":"owner-after"}}}),
            None,
        ),
        &after,
    )
    .unwrap_err();
    assert!(refusal.to_string().contains("current authenticated user"));
}

#[test]
fn searches_literal_descriptions_after_nul_with_ascii_only_case_folding() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let first = write(
        &tickets,
        1,
        json!({"action":"create","input":{
            "title":"Fixture","project":"project","description":"Prefix\0NeEdLe_%\\suffix \u{00c4}"
        }}),
    )
    .ticket;
    write(
        &tickets,
        2,
        json!({"action":"create","input":{
            "title":"Fixture","project":"project","description":"Other needle without punctuation"
        }}),
    );
    for text in ["needle_%", "NeEdLe_%", "\\suffix", "\u{00c4}"] {
        let query = json!({"query":text});
        let page = tickets.list(&query).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|ticket| ticket.id.as_str())
                .collect::<Vec<_>>(),
            [first.id.as_str()],
            "{text}"
        );
        assert_eq!(
            tickets.counts(&query).unwrap().counts[&TicketStatus::Open],
            1
        );
    }
    assert!(
        tickets
            .list(&json!({"query":"\u{00e4}"}))
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn filters_by_project_owner_status_priority_and_literal_search_label_without_wildcard_leakage() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let first = write(
        &tickets,
        1,
        json!({"action":"create","input":{
            "title":"A_100% match","project":"Release","priority":1,"labels":["label"],
            "assignee":{"kind":"user","ownerKey":"fixture-owner"}
        }}),
    )
    .ticket;
    write(
        &tickets,
        2,
        json!({"action":"create","input":{"title":"A different match","project":"Other"}}),
    );
    let expect_first = |query: Value| {
        let page = tickets.list(&query).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|ticket| ticket.id.as_str())
                .collect::<Vec<_>>(),
            [first.id.as_str()]
        );
    };
    expect_first(json!({"project":"Release","label":"label","priority":1,
        "assignee":{"kind":"user","ownerKey":"fixture-owner"}}));
    expect_first(json!({"query":"_100%"}));
    expect_first(json!({"query":first.id}));
    assert!(
        tickets
            .list(&json!({"query":"\\"}))
            .unwrap()
            .items
            .is_empty()
    );
    write(
        &tickets,
        3,
        json!({"action":"close","ticketId":first.id,"expectedRevision":1}),
    );
    assert_eq!(tickets.list(&json!({})).unwrap().items.len(), 1);
    assert_eq!(
        tickets
            .list(&json!({"includeClosed":true}))
            .unwrap()
            .items
            .len(),
        2
    );
    expect_first(json!({"status":"closed"}));
    let counts = tickets.counts(&json!({})).unwrap();
    assert_eq!(
        serde_json::to_value(counts.counts).unwrap(),
        json!({"open":1,"in-progress":0,"in-review":0,"closed":0})
    );
    assert_eq!(
        tickets
            .counts(&json!({"includeClosed":true}))
            .unwrap()
            .counts[&TicketStatus::Closed],
        1
    );
    assert_eq!(
        tickets.facets(Facet::Project, "Re").unwrap().values,
        ["Release"]
    );
    assert_eq!(tickets.facets(Facet::Label, "").unwrap().values, ["label"]);
}

#[test]
fn packs_a_requested_100_maximum_sized_summaries_into_complete_byte_bounded_pages() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let labels: Vec<_> = (0..20)
        .map(|index| format!("{index:02}{}", "\u{1f600}".repeat(62)))
        .collect();
    let payload = json!({"action":"create","input":{
        "title":"\u{1f600}".repeat(240),"project":"\"".repeat(4096),"labels":labels,
    }});
    for number in 1..=100 {
        write(&tickets, number, payload.clone());
    }
    let mut page = tickets.list(&json!({"limit":100})).unwrap();
    assert!((1..100).contains(&page.items.len()));
    let mut ids = Vec::new();
    loop {
        assert!(serde_json::to_vec(&page).unwrap().len() <= TICKET_LIMITS.http_bytes);
        ids.extend(page.items.iter().map(|ticket| ticket.id.clone()));
        let Some(cursor) = page.next_before_number else {
            break;
        };
        assert_eq!(Some(cursor), page.items.last().map(|ticket| ticket.number));
        page = tickets
            .list(&json!({"limit":100,"beforeNumber":cursor,
            "expectedCollectionRevision":page.version.collection_revision}))
            .unwrap();
    }
    assert_eq!(
        ids,
        (1..=100)
            .rev()
            .map(|id| format!("G-{id}"))
            .collect::<Vec<_>>()
    );
    let query = parse_ticket_list_query(&json!({"limit":100})).unwrap();
    let error = tickets
        .read_command(
            TicketReadPayload::List { query },
            &caller(None).authority,
            json!({"ref": "x".repeat(TICKET_LIMITS.markup_bytes)}),
        )
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_RESULT_TOO_LARGE);
}

#[test]
fn packs_comment_continuation_without_skipping_an_overflow_record() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let ticket = write(&tickets, 1, create_payload()).ticket;
    for number in 2..=4 {
        write(
            &tickets,
            number,
            json!({"action":"comment","ticketId":ticket.id,"body":"x".repeat(30_000)}),
        );
    }
    let authority = caller(None).authority;
    let read = |query: Value| {
        let query = parse_ticket_read_query(&query).unwrap();
        tickets.read_command(TicketReadPayload::Read { query }, &authority, json!({}))
    };
    let mut query = json!({"ticketId":ticket.id});
    let mut sequences = Vec::new();
    loop {
        let TicketResultData::Read(detail) = read(query).unwrap() else {
            panic!("expected ticket detail");
        };
        let [comment] = detail.comments.items.as_slice() else {
            panic!("expected one comment at a time");
        };
        sequences.push(comment.comment.sequence);
        let Some(cursor) = detail.comments.next_before_sequence else {
            break;
        };
        assert_eq!(cursor, comment.comment.sequence);
        query = json!({"ticketId":ticket.id,"beforeCommentSequence":cursor,
            "expectedCollectionRevision":detail.version.collection_revision});
    }
    assert_eq!(sequences, [3, 2, 1]);
    write(
        &tickets,
        5,
        json!({"action":"comment","ticketId":ticket.id,"body":"x".repeat(TICKET_LIMITS.body_bytes)}),
    );
    let error = read(json!({"ticketId":ticket.id})).unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_RESULT_TOO_LARGE);
    let TicketResultData::Read(detail) =
        read(json!({"ticketId":ticket.id,"includeDescription":false,"commentLimit":0})).unwrap()
    else {
        panic!("expected ticket detail");
    };
    assert_eq!(detail.ticket.description, None);
    assert!(detail.comments.items.is_empty());
    assert_eq!(detail.comments.next_before_sequence, None);
}

#[test]
fn declines_stale_list_and_counts_revisions_before_mixing_pages() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    for number in 1..=2 {
        write(&tickets, number, create_payload());
    }
    let first = tickets.list(&json!({"limit":1})).unwrap();
    write(&tickets, 3, create_payload());
    let revision = first.version.collection_revision;
    for error in [
        tickets.list(&json!({"beforeNumber":first.next_before_number.unwrap(),"expectedCollectionRevision":revision})).unwrap_err(),
        tickets.counts(&json!({"expectedCollectionRevision":revision})).unwrap_err(),
    ] {
        assert_eq!(code(error), ErrorCode::TICKET_COLLECTION_CHANGED);
    }
}

#[test]
fn original_and_rust_read_and_write_the_same_ticket_store_and_operation_log() {
    let root = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(root.path().join("tickets.sqlite")).unwrap();
    db.execute_batch(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tickets-seed.sql"
    )))
    .unwrap();
    db.close().unwrap();
    let seeded: Value = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tickets-seeded.json"
    )))
    .unwrap();
    let tickets = service(root.path());
    let first = write(
        &tickets,
        1,
        json!({"action":"create","input":{"title":"Bun ticket","project":"project",
        "labels":["beta","alpha"],"assignee":{"kind":"user","ownerKey":"fixture-owner"}}}),
    );
    assert_eq!(serde_json::to_value(&first).unwrap(), seeded["created"]);
    assert_eq!(tickets.list(&json!({})).unwrap().items.len(), 1);
    let first_comment = write(
        &tickets,
        2,
        json!({"action":"comment","ticketId":"G-1","body":"Original comment"}),
    );
    assert_eq!(
        serde_json::to_value(first_comment).unwrap(),
        seeded["comment"]
    );

    let second = write(
        &tickets,
        3,
        json!({"action":"create","input":{"title":"Rust ticket","project":"project","parentId":"G-1"}}),
    );
    let closed = write(
        &tickets,
        4,
        json!({"action":"close","ticketId":"G-1","expectedRevision":1,"comment":"Rust closure"}),
    );
    assert_eq!(second.ticket.number, 2);
    let detail = tickets
        .read(&json!({"ticketId":"G-1"}), &caller(None).authority)
        .unwrap();
    let history = tickets.history(&json!({"ticketId":"G-1"})).unwrap();
    let list = tickets.list(&json!({"includeClosed":true})).unwrap();
    let facets = tickets.facets(Facet::Label, "a").unwrap();
    tickets.close();

    let receipt_id = &closed.comment.as_ref().unwrap().id;
    assert_eq!(
        uuid::Uuid::parse_str(receipt_id).unwrap().get_version_num(),
        4
    );
    let expected = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tickets-after-close.json"
    ))
    .replace("66666666-6666-4666-8666-666666666666", receipt_id);
    let observed: Value = garcon_js::json::from_str(&expected).unwrap();
    for (key, expected) in [
        ("created", serde_json::to_value(second).unwrap()),
        ("closed", serde_json::to_value(closed).unwrap()),
        ("detail", serde_json::to_value(detail).unwrap()),
        ("history", serde_json::to_value(history).unwrap()),
        ("list", serde_json::to_value(list).unwrap()),
        ("facets", serde_json::to_value(facets).unwrap()),
    ] {
        assert_eq!(expected, observed[key], "{key}");
    }
    let reopened = service(root.path());
    let params = json!({"action":"link","ticketId":"G-1","expectedRevision":2,"targetId":"G-2","targetRevision":1,"kind":"related"});
    assert_eq!(
        serde_json::to_value(write(&reopened, 5, params)).unwrap(),
        observed["linked"]
    );
    assert_eq!(
        reopened
            .read(&json!({"ticketId":"G-2"}), &caller(None).authority)
            .unwrap()
            .links
            .len(),
        1
    );
}

fn database_bytes(directory: &Path) -> (Vec<u8>, Vec<u8>) {
    (
        fs::read(directory.join("tickets.sqlite")).unwrap(),
        fs::read(directory.join("tickets.sqlite-wal")).unwrap(),
    )
}

#[test]
fn checks_unknown_chats_after_admission_and_operation_lookup_without_consuming_state() {
    let root = tempfile::tempdir().unwrap();
    let chat = "1000000000000001";
    let payload = json!({"action":"create","input":{"project":"project","title":"Seeded","assignee":{"kind":"chat","chatId":chat}}});
    let first = TicketService::new(
        root.path(),
        TicketStoreOptions::default(),
        TicketServiceOptions {
            chat_exists: Rc::new(move |id| id == chat),
            ..options()
        },
    );
    let from_chat = request(first.store_id(), 1, payload.clone(), Some(chat));
    let signal = CancellationToken::new();
    let created = first
        .execute_http(from_chat.clone(), caller(Some(chat)), &signal)
        .unwrap();
    first.close();

    let allow_commands = Rc::new(Cell::new(true));
    let events = Rc::new(RefCell::new(Vec::new()));
    let clock = Rc::new(ManualClock::new(i64::MAX));
    let tickets = TicketService::new(
        root.path(),
        TicketStoreOptions::default(),
        TicketServiceOptions {
            commands_enabled: Rc::new({
                let flag = allow_commands.clone();
                move || flag.get()
            }),
            on_invalidated: Some(Rc::new({
                let events = events.clone();
                move |revision| {
                    events.borrow_mut().push(revision);
                    Ok(())
                }
            })),
            clock: clock.clone(),
            ..options()
        },
    );
    assert_eq!(
        tickets
            .execute_http(from_chat.clone(), caller(Some(chat)), &signal)
            .unwrap(),
        created
    );
    let conflicting = request(tickets.store_id(), 1, create_payload(), Some(chat));
    assert_eq!(
        code(
            tickets
                .execute_http(conflicting, caller(Some(chat)), &signal)
                .unwrap_err()
        ),
        ErrorCode::TICKET_REQUEST_CONFLICT
    );
    let stale = request(
        "00000000-0000-4000-8000-000000000000",
        2,
        payload.clone(),
        Some(chat),
    );
    assert_eq!(
        code(
            tickets
                .execute_http(stale, caller(Some(chat)), &signal)
                .unwrap_err()
        ),
        ErrorCode::TICKET_STORE_CHANGED
    );
    allow_commands.set(false);
    assert_eq!(
        code(
            tickets
                .execute_http(from_chat, caller(Some(chat)), &signal)
                .unwrap_err()
        ),
        ErrorCode::TICKET_COMMANDS_DISABLED
    );
    allow_commands.set(true);

    let before = database_bytes(root.path());
    for from_chat in [None, Some(chat)] {
        let deferred = request(tickets.store_id(), 2, payload.clone(), from_chat);
        assert_eq!(
            code(
                tickets
                    .execute_http(deferred, caller(from_chat), &signal)
                    .unwrap_err()
            ),
            ErrorCode::TICKET_CHAT_NOT_FOUND,
        );
        assert_eq!(database_bytes(root.path()), before);
    }
    assert!(events.borrow().is_empty());
    clock.set(1_735_776_000_000);
    let next = write(&tickets, 2, create_payload());
    assert_eq!(next.ticket.number, 2);
    assert_eq!(*events.borrow(), [2]);
}

#[test]
fn rolls_back_domain_history_and_retry_record_together_and_fences_unknown_commit_failures() {
    let root = tempfile::tempdir().unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let store = TicketStoreOptions {
        before_commit: Some(Box::new({
            let flag = fail.clone();
            move || {
                if flag.load(Ordering::Relaxed) {
                    Err("synthetic commit failure".into())
                } else {
                    Ok(())
                }
            }
        })),
        ..Default::default()
    };
    let invalidations = Rc::new(RefCell::new(Vec::new()));
    let mut options = options();
    options.on_invalidated = Some(Rc::new({
        let invalidations = invalidations.clone();
        move |revision| {
            invalidations.borrow_mut().push(revision);
            Ok(())
        }
    }));
    let tickets = TicketService::new(root.path(), store, options);
    let first = write(&tickets, 1, create_payload());
    let close = request(
        tickets.store_id(),
        2,
        json!({"action":"close","ticketId":"G-1","expectedRevision":1,"comment":"Atomic close."}),
        None,
    );
    let signal = CancellationToken::new();
    fail.store(true, Ordering::Relaxed);
    assert_eq!(
        code(
            tickets
                .execute_http(close.clone(), caller(None), &signal)
                .unwrap_err()
        ),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );
    assert_eq!(
        code(tickets.list(&json!({})).unwrap_err()),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );
    assert_eq!(*invalidations.borrow(), [1]);

    let reopened = service(root.path());
    let detail = reopened
        .read(&json!({"ticketId":"G-1"}), &caller(None).authority)
        .unwrap();
    assert!(
        ticket_records::same_ticket(&detail.ticket, &first.ticket),
        "{:?} differs from {:?}",
        detail.ticket,
        first.ticket
    );
    assert!(detail.comments.items.is_empty());
    assert_eq!(
        reopened
            .history(&json!({"ticketId":"G-1"}))
            .unwrap()
            .items
            .len(),
        1
    );
    let retried = reopened.execute_http(close, caller(None), &signal).unwrap();
    assert_eq!(retried.ticket.status, TicketStatus::Closed);
    assert_eq!(
        reopened
            .history(&json!({"ticketId":"G-1"}))
            .unwrap()
            .items
            .len(),
        3
    );
}

fn verify_version_and_journal(database: &Connection, version: i64, journal: &str) {
    assert_eq!(
        database
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        version
    );
    assert_eq!(
        database
            .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .unwrap(),
        journal
    );
}

fn ticket_meta_tables(database: &Connection) -> i64 {
    database
        .query_row(
            "SELECT count(*) AS count FROM sqlite_schema WHERE name='ticket_meta'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn counter_exhaustion_rejects_before_partial_effects() {
    let root = tempfile::tempdir().unwrap();
    let original = service(root.path());
    let first = write(&original, 1, create_payload());
    original.close();
    Connection::open(root.path().join("tickets.sqlite"))
        .unwrap()
        .execute_batch("UPDATE ticket_meta SET revision=9007199254740990;")
        .unwrap();
    let tickets = service(root.path());
    let request = request(
        tickets.store_id(),
        2,
        json!({"action":"comment","ticketId":first.ticket.id,
            "body":"Must roll back."}),
        None,
    );
    let error = tickets
        .execute_http(request, caller(None), &CancellationToken::new())
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    let detail = tickets
        .read(
            &json!({"ticketId":first.ticket.id}),
            &caller(None).authority,
        )
        .unwrap();
    assert_eq!(detail.ticket.revision, first.ticket.revision);
    assert!(detail.comments.items.is_empty());
    assert_eq!(
        tickets
            .history(&json!({"ticketId":first.ticket.id}))
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn fences_a_normalized_label_without_repairing_canonical_records() {
    for sql in [
        "DELETE FROM ticket_labels",
        "INSERT INTO ticket_labels VALUES (1, 'Unexpected')",
    ] {
        let root = tempfile::tempdir().unwrap();
        let tickets = service(root.path());
        write(
            &tickets,
            1,
            json!({"action":"create","input":{"title":"Fixture","project":"project","labels":["Canonical"]}}),
        );
        tickets.close();
        let path = root.path().join("tickets.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(sql).unwrap();
        drop(db);
        let original = fs::read(&path).unwrap();
        assert_eq!(
            code(
                TicketStore::open(root.path(), TicketStoreOptions::default())
                    .err()
                    .unwrap()
            ),
            ErrorCode::TICKET_STORAGE_UNAVAILABLE
        );
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn rejects_parent_and_blocking_cycles_without_consuming_revisions() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    write(&tickets, 1, create_payload());
    write(
        &tickets,
        2,
        json!({"action":"create","input":{"title":"Child","project":"project","parentId":"G-1"}}),
    );
    write(
        &tickets,
        3,
        json!({"action":"link","ticketId":"G-1","expectedRevision":1,"targetId":"G-2","targetRevision":1,"kind":"blocks"}),
    );
    for payload in [
        json!({"action":"update","ticketId":"G-1","expectedRevision":2,"patch":{"parentId":"G-2"}}),
        json!({"action":"link","ticketId":"G-2","expectedRevision":2,"targetId":"G-1","targetRevision":2,"kind":"blocks"}),
    ] {
        let request = request(tickets.store_id(), 4, payload, None);
        let error = tickets
            .execute_http(request, caller(None), &CancellationToken::new())
            .unwrap_err();
        assert_eq!(code(error), ErrorCode::TICKET_RELATIONSHIP_CYCLE);
    }
    let detail = tickets
        .read(&json!({"ticketId":"G-1"}), &caller(None).authority)
        .unwrap();
    assert_eq!(detail.ticket.parent_id, None);
    assert_eq!(detail.ticket.revision, 2);
    assert_eq!(detail.links.len(), 1);
    assert_eq!(detail.version.collection_revision, 3);
}

#[test]
fn creates_only_the_ticket_database_and_ticket_owned_schema() {
    let root = tempfile::tempdir().unwrap();
    service(root.path());
    assert!(root.path().join("tickets.sqlite").exists());
    assert!(!root.path().join("issues.sqlite").exists());
    let names: Vec<String> = TicketStore::open(root.path(), TicketStoreOptions::default())
        .unwrap()
        .read(|database| {
            let names = database
                .prepare("SELECT name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(names)
        })
        .unwrap();
    assert!(names.contains(&"tickets".to_owned()));
    assert!(names.contains(&"ticket_operations".to_owned()));
    assert!(names.iter().all(|name| name.starts_with("ticket")));
}

#[test]
fn verifies_requested_durability_settings_and_refuses_a_vfs_that_cannot_provide_wal() {
    let root = tempfile::tempdir().unwrap();
    TicketStore::open(root.path(), TicketStoreOptions::default())
        .unwrap()
        .read(|database| {
            let journal: String =
                database.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            let foreign_keys: i64 =
                database.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
            let synchronous: i64 =
                database.pragma_query_value(None, "synchronous", |row| row.get(0))?;
            assert_eq!((journal.as_str(), foreign_keys, synchronous), ("wal", 1, 2));
            Ok(())
        })
        .unwrap();
    assert!(
        configure_durable_sqlite(&Connection::open_in_memory().unwrap())
            .unwrap_err()
            .to_string()
            .contains("Unsupported SQLite durability configuration")
    );
}

#[test]
fn does_not_alter_the_journal_or_contents_of_an_unrecognized_sqlite_database_at_version() {
    for version in [0, 1, 99] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tickets.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(&format!("CREATE TABLE unrelated(value TEXT); INSERT INTO unrelated VALUES ('Synthetic'); PRAGMA user_version={version};")).unwrap();
        drop(db);
        assert_eq!(
            code(
                TicketStore::open(root.path(), TicketStoreOptions::default())
                    .err()
                    .unwrap()
            ),
            ErrorCode::TICKET_STORAGE_UNAVAILABLE
        );
        let db = Connection::open(path).unwrap();
        verify_version_and_journal(&db, version, "delete");
        assert_eq!(
            db.query_row("SELECT value FROM unrelated", [], |row| row
                .get::<_, String>(0))
                .unwrap(),
            "Synthetic"
        );
    }
}

fn replace_with_unrelated_database(
    path: &Path,
    moved: &Path,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    fs::rename(path, moved)?;
    Connection::open(path)?.execute_batch(
        "CREATE TABLE unrelated(value TEXT); INSERT INTO unrelated VALUES ('Synthetic replacement');",
    )?;
    Ok(())
}

#[test]
fn fences_a_regular_file_replacement_between_sqlite_open_and_pathname_validation_before_journal_changes()
 {
    let root = tempfile::tempdir().unwrap();
    let (path, moved) = (
        root.path().join("tickets.sqlite"),
        root.path().join("original.sqlite"),
    );
    let actual_error = garcon_stores::private_sqlite::open_private_sqlite_database(&path, || {
        replace_with_unrelated_database(&path, &moved)
    })
    .err()
    .unwrap();
    assert_eq!(
        actual_error.to_string(),
        "SQLite database was replaced while opening."
    );

    let other = tempfile::tempdir().unwrap();
    let (path, moved) = (
        other.path().join("tickets.sqlite"),
        other.path().join("original.sqlite"),
    );
    let candidates = [
        path.clone(),
        moved.clone(),
        root.path().join("tickets.sqlite"),
        root.path().join("original.sqlite"),
    ];
    assert_eq!(
        code(
            TicketStore::open(
                other.path(),
                TicketStoreOptions {
                    after_database_open: Some(Box::new(move || {
                        replace_with_unrelated_database(&path, &moved)
                    })),
                    ..Default::default()
                },
            )
            .err()
            .unwrap()
        ),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );

    for candidate in candidates {
        let database = Connection::open(candidate).unwrap();
        verify_version_and_journal(&database, 0, "delete");
        assert_eq!(ticket_meta_tables(&database), 0);
    }
}

#[test]
fn rejects_an_incomplete_ticket_schema_and_invalid_sentinel_before_persistent_journal_conversion() {
    for sql in [
        "DROP TABLE ticket_activity",
        "UPDATE ticket_meta SET store_id='invalid'",
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tickets.sqlite");
        TicketStore::open(root.path(), TicketStoreOptions::default())
            .unwrap()
            .close();
        let damaged = Connection::open(&path).unwrap();
        damaged.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
        damaged.execute_batch(sql).unwrap();
        drop(damaged);
        assert_eq!(
            code(
                TicketStore::open(root.path(), TicketStoreOptions::default())
                    .err()
                    .unwrap()
            ),
            ErrorCode::TICKET_STORAGE_UNAVAILABLE
        );
        verify_version_and_journal(&Connection::open(path).unwrap(), 1, "delete");
    }
}

#[test]
fn continues_monotonically_allocated_ticket_numbers_after_closing_and_reopening() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let first = write(&tickets, 1, create_payload()).ticket;
    write(
        &tickets,
        2,
        json!({"action":"close","ticketId":first.id,"expectedRevision":first.revision}),
    );
    tickets.close();
    let tickets = service(root.path());
    assert_eq!(
        write(&tickets, 3, create_payload()).ticket.number,
        first.number + 1
    );
}

#[cfg(unix)]
fn ticket_file_modes(root: &Path) -> [u32; 3] {
    use std::os::unix::fs::PermissionsExt;
    ["", "-wal", "-shm"].map(|suffix| {
        fs::metadata(root.join(format!("tickets.sqlite{suffix}")))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    })
}

#[cfg(unix)]
#[test]
fn reopen_preserves_immutable_identity_and_creates_or_repairs_private_file_modes() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let initial = tickets.bootstrap(&caller(None).authority).unwrap();
    write(&tickets, 1, create_payload());
    assert_eq!(ticket_file_modes(root.path()), [0o600; 3]);
    for suffix in ["", "-wal", "-shm"] {
        fs::set_permissions(
            root.path().join(format!("tickets.sqlite{suffix}")),
            fs::Permissions::from_mode(0o666),
        )
        .unwrap();
    }

    let repair = TicketStore::open(root.path(), TicketStoreOptions::default()).unwrap();
    assert_eq!(ticket_file_modes(root.path()), [0o600; 3]);
    drop(repair);
    tickets.close();
    let reopened = service(root.path());
    let bootstrap = reopened.bootstrap(&caller(None).authority).unwrap();
    assert_eq!(bootstrap.version.store_id, initial.version.store_id);
    assert_eq!(bootstrap.version.collection_revision, 1);
    assert_eq!(bootstrap.viewer_key, initial.viewer_key);
    assert_eq!(ticket_file_modes(root.path()), [0o600; 3]);
}

// A umask belongs to the process, so the permissive one is set in a child that runs this test.
#[cfg(unix)]
#[test]
fn permissive_umask_child() {
    let Ok(directory) = std::env::var("GARCON_TICKET_PERMISSIVE_UMASK") else {
        return;
    };
    // SAFETY: The umask changes only this isolated child process.
    unsafe {
        libc::umask(0);
    }
    let directory = Path::new(&directory);
    let store = TicketStore::open(directory, TicketStoreOptions::default()).unwrap();
    for mode in ticket_file_modes(directory) {
        assert_eq!(mode, 0o600);
    }
    store.close();
}

#[cfg(unix)]
#[test]
fn a_permissive_umask_in_an_isolated_process_cannot_expose_sqlite_sidecars() {
    use std::os::unix::fs::DirBuilderExt;

    let mut builder = fs::DirBuilder::new();
    builder.mode(0o777);
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("permissive");
    builder.create(&child).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "permissive_umask_child", "--nocapture"])
        .env("GARCON_TICKET_PERMISSIVE_UMASK", &child)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_or_nonregular_databases_and_sidecars() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    for suffix in ["", "-wal", "-shm"] {
        let source = root.path().join(format!("tickets.sqlite{suffix}"));
        fs::set_permissions(&source, fs::Permissions::from_mode(0o666)).unwrap();
        let other = root.path().join(if suffix.is_empty() {
            "case-main".to_owned()
        } else {
            format!("case{suffix}")
        });
        fs::create_dir(&other).unwrap();
        symlink(&source, other.join(format!("tickets.sqlite{suffix}"))).unwrap();
        assert_eq!(
            code(
                TicketStore::open(&other, TicketStoreOptions::default())
                    .err()
                    .unwrap()
            ),
            ErrorCode::TICKET_STORAGE_UNAVAILABLE
        );
        assert_eq!(
            fs::metadata(&source).unwrap().permissions().mode() & 0o777,
            0o666
        );
    }
    tickets.close();

    let nonregular = root.path().join("nonregular");
    fs::create_dir(&nonregular).unwrap();
    fs::create_dir(nonregular.join("tickets.sqlite")).unwrap();
    assert_eq!(
        code(
            TicketStore::open(&nonregular, TicketStoreOptions::default())
                .err()
                .unwrap()
        ),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );
}

#[test]
fn rejects_unknown_schema_and_inconsistent_normalized_records_without_rebuilding() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let first = write(&tickets, 1, create_payload()).ticket;
    TicketStore::open(root.path(), TicketStoreOptions::default())
        .unwrap()
        .read(|database| {
            database.execute(
                "UPDATE tickets SET status='in-progress' WHERE number=?",
                [first.number as i64],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        code(tickets.list(&json!({})).unwrap_err()),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );
    tickets.close();
    Connection::open(root.path().join("tickets.sqlite"))
        .unwrap()
        .execute_batch("PRAGMA user_version=99")
        .unwrap();
    assert_eq!(
        code(
            TicketStore::open(root.path(), TicketStoreOptions::default())
                .err()
                .unwrap()
        ),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE
    );
}

fn attempt(
    tickets: &TicketService,
    number: u64,
    payload: Value,
) -> std::result::Result<TicketWriteResult, Box<dyn std::error::Error>> {
    tickets.execute_http(
        request(tickets.store_id(), number, payload, None),
        caller(None),
        &CancellationToken::new(),
    )
}

fn create_ticket(tickets: &TicketService, number: u64, parent: Option<&str>) -> Ticket {
    let mut input = json!({"title":"Synthetic","project":"project"});
    if let Some(parent) = parent {
        input["parentId"] = json!(parent);
    }
    write(tickets, number, json!({"action":"create","input":input})).ticket
}

fn current(tickets: &TicketService, id: &str) -> Ticket<Option<String>> {
    tickets
        .read(
            &json!({"ticketId": id, "commentLimit": 0}),
            &caller(None).authority,
        )
        .unwrap()
        .ticket
}

// A chain of the given length and a separate ticket that has one child.
// Request identities start at `first`; the next unused one is returned last.
fn chain_and_subtree(
    tickets: &TicketService,
    length: u64,
    first: u64,
) -> (Ticket, Ticket, Ticket, u64) {
    let mut number = first;
    let mut deepest = create_ticket(tickets, number, None);
    for _ in 1..length {
        number += 1;
        let parent = deepest.id.clone();
        deepest = create_ticket(tickets, number, Some(&parent));
    }
    let subtree = create_ticket(tickets, number + 1, None);
    let parent = subtree.id.clone();
    let child = create_ticket(tickets, number + 2, Some(&parent));
    (deepest, subtree, child, number + 3)
}

fn move_under_subtree(
    tickets: &TicketService,
    number: u64,
    subtree: &Ticket,
    parent: &Ticket,
) -> std::result::Result<TicketWriteResult, Box<dyn std::error::Error>> {
    attempt(
        tickets,
        number,
        json!({"action":"update","ticketId":subtree.id,"expectedRevision":subtree.revision,
            "patch":{"parentId":parent.id}}),
    )
}

#[test]
fn ancestry_bounds_include_existing_descendants_when_moving_a_subtree() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let (deepest, subtree, child, number) = chain_and_subtree(&tickets, 100, 1);

    let error = move_under_subtree(&tickets, number, &subtree, &deepest).unwrap_err();

    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    assert_eq!(current(&tickets, &subtree.id).parent_id, None);
    assert_eq!(
        current(&tickets, &child.id).parent_id,
        Some(subtree.id.clone())
    );
}

#[test]
fn ancestry_limit_admits_one_hundred_levels_in_total_and_refuses_one_more() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let (deepest, subtree, child, number) = chain_and_subtree(&tickets, 101, 1);
    let error = move_under_subtree(&tickets, number, &subtree, &deepest).unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    assert_eq!(current(&tickets, &subtree.id).parent_id, None);
    assert_eq!(
        current(&tickets, &child.id).parent_id,
        Some(subtree.id.clone())
    );

    let before = tickets.list(&json!({})).unwrap();
    let parent = deepest.id.clone();
    let error = attempt(
        &tickets,
        number + 1,
        json!({"action":"create","input":{"title":"Too deep","project":"project","parentId":parent}}),
    )
    .unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    assert_eq!(tickets.list(&json!({})).unwrap(), before);

    let (deepest, subtree, _, number) = chain_and_subtree(&tickets, 99, number + 2);
    move_under_subtree(&tickets, number, &subtree, &deepest).unwrap();
    assert_eq!(
        current(&tickets, &subtree.id).parent_id,
        Some(deepest.id.clone())
    );
}

#[test]
fn combined_link_cap_includes_related_and_incoming_blocking_edges() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let hub = write(&tickets, 1, create_payload()).ticket;
    let mut number = 2;
    for index in 0..100 {
        let other = write(&tickets, number, create_payload()).ticket;
        number += 1;
        let hub = current(&tickets, &hub.id);
        write(
            &tickets,
            number,
            json!({"action":"link","ticketId":other.id,"expectedRevision":other.revision,
                "targetId":hub.id,"targetRevision":hub.revision,
                "kind": if index % 2 == 0 { "blocks" } else { "related" }}),
        );
        number += 1;
    }
    let extra = write(&tickets, number, create_payload()).ticket;
    number += 1;
    let hub = current(&tickets, &hub.id);

    let error = attempt(
        &tickets,
        number,
        json!({"action":"link","ticketId":hub.id,"expectedRevision":hub.revision,
            "targetId":extra.id,"targetRevision":extra.revision,"kind":"related"}),
    )
    .unwrap_err();

    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    let detail = tickets
        .read(&json!({"ticketId": hub.id}), &caller(None).authority)
        .unwrap();
    assert_eq!(detail.links.len(), 100);
    assert_eq!(current(&tickets, &extra.id).revision, 1);
}

// Rewrites every stored "G-<number>" reference to the legacy "ISS-<number>" spelling.
fn edit_stored_payloads(root: &Path, columns: &[(&str, &str)], edit: impl Fn(&str) -> String) {
    let store = TicketStore::open(root, TicketStoreOptions::default()).unwrap();
    store
        .transaction(|database| {
            for (table, column) in columns {
                let rows: Vec<(i64, String)> = database
                    .prepare(&format!("SELECT rowid, {column} AS payload FROM {table}"))?
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut update =
                    database.prepare(&format!("UPDATE {table} SET {column}=? WHERE rowid=?"))?;
                for (rowid, payload) in rows {
                    update.execute(params![edit(&payload), rowid])?;
                }
            }
            Ok(())
        })
        .unwrap();
}

fn relabel_stored_identifiers(root: &Path) {
    let identifier = regex::Regex::new(r#""G-([0-9]+)""#).unwrap();
    edit_stored_payloads(
        root,
        &[
            ("tickets", "payload_json"),
            ("ticket_comments", "payload_json"),
            ("ticket_activity", "payload_json"),
            ("ticket_operations", "result_json"),
        ],
        |payload| identifier.replace_all(payload, r#""ISS-$1""#).into_owned(),
    );
}

#[test]
fn reads_original_ticket_snapshots_comments_history_and_create_receipts_using_g_identifiers() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let create = json!({"action":"create","input":{"title":"Synthetic parent","project":"Release",
        "description":"Literal ISS-1 remains authored text."}});
    let original = write(&tickets, 1, create.clone());
    let child = write(
        &tickets,
        2,
        json!({"action":"create","input":{"title":"Synthetic child",
        "project":"Release","parentId":original.ticket.id}}),
    )
    .ticket;
    write(
        &tickets,
        3,
        json!({"action":"comment","ticketId":child.id,
        "body":"Literal ISS-2 remains authored text."}),
    );
    write(
        &tickets,
        4,
        json!({"action":"link","ticketId":original.ticket.id,"expectedRevision":1,
        "targetId":child.id,"targetRevision":child.revision,"kind":"related"}),
    );
    write(
        &tickets,
        5,
        json!({"action":"update","ticketId":child.id,"expectedRevision":2,
        "patch":{"parentId":null}}),
    );
    relabel_stored_identifiers(root.path());
    tickets.close();
    let tickets = service(root.path());
    let authority = caller(None).authority;

    let detail = tickets
        .read(&json!({"ticketId":"G-2"}), &authority)
        .unwrap();
    assert_eq!(detail.ticket.id, "G-2");
    assert_eq!(
        serde_json::to_value(&detail.links[0]).unwrap(),
        json!({"sourceId":"G-1","targetId":"G-2","kind":"related"})
    );
    let comment = &detail.comments.items[0].comment;
    assert_eq!(
        (comment.ticket_id.as_str(), comment.body.as_deref()),
        ("G-2", Some("Literal ISS-2 remains authored text."))
    );
    let history = tickets.history(&json!({"ticketId":"G-2"})).unwrap().items;
    let history: Vec<Value> = history
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert!(history.iter().all(|event| event["ticketId"] == "G-2"));
    let of_action = |action: &str| {
        history
            .iter()
            .find(|event| event["action"] == action)
            .unwrap()
    };
    assert_eq!(of_action("created")["ticket"]["parentId"], "G-1");
    assert_eq!(
        of_action("updated")["changes"][0],
        json!({"field":"parentId","before":"G-1","after":null})
    );
    assert_eq!(attempt(&tickets, 1, create).unwrap(), original);
    let page = tickets.list(&json!({"query":"G-2"})).unwrap();
    assert_eq!(
        page.items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["G-2"]
    );
    assert_eq!(
        tickets
            .read(&json!({"ticketId":"G-1"}), &authority)
            .unwrap()
            .ticket
            .description,
        Some("Literal ISS-1 remains authored text.".into())
    );
    let updated = write(
        &tickets,
        6,
        json!({"action":"update","ticketId":"G-2",
        "expectedRevision":detail.ticket.revision,"patch":{"title":"Synthetic updated child"}}),
    );
    assert_eq!(updated.ticket.id, "G-2");
    let stored = TicketStore::open(root.path(), TicketStoreOptions::default()).unwrap();
    let payload = stored
        .read(|database| {
            Ok(database.query_row(
                "SELECT payload_json FROM tickets WHERE number=2",
                [],
                |row| row.get::<_, String>(0),
            )?)
        })
        .unwrap();
    assert_eq!(
        garcon_js::json::from_str::<Value>(&payload).unwrap()["id"],
        "G-2"
    );
}

#[test]
fn bounds_indexed_reads_on_a_synthetic_10k_ticket_50k_comment_workspace() {
    let root = tempfile::tempdir().unwrap();
    let tickets = service(root.path());
    let seed = serde_json::to_value(write(&tickets, 1, create_payload()).ticket).unwrap();
    let store = TicketStore::open(root.path(), TicketStoreOptions::default()).unwrap();
    let authority_key = ticket_authority_key(&caller(None).authority);
    store
        .transaction(|database| {
            let mut insert_ticket = database.prepare("INSERT INTO tickets
    (number,revision,project,status,resolution,priority,payload_json) VALUES (?,1,?,?,NULL,2,?)")?;
            let mut insert_comment =
                database.prepare("INSERT INTO ticket_comments VALUES (?,?,?,1,?,NULL,?)")?;
            for number in 1..=10_000u64 {
                let mut ticket = seed.clone();
                ticket["id"] = json!(format!("G-{number}"));
                ticket["number"] = json!(number);
                ticket["project"] = json!(format!("Project-{}", number % 10));
                ticket["status"] =
                    json!(if number % 3 == 0 { "in-progress" } else { "open" });
                if number != 1 {
                    insert_ticket.execute(params![
                        number as i64,
                        ticket["project"].as_str(),
                        ticket["status"].as_str(),
                        serde_json::to_string(&ticket)?
                    ])?;
                }
                for sequence in 1..=5u64 {
                    let id = format!("11111111-1111-4111-8111-{:012}", number * 5 + sequence);
                    let comment = json!({"id": id, "ticketId": ticket["id"], "sequence": sequence,
                        "revision": 1, "body": "Synthetic discussion.", "author": seed["createdBy"],
                        "createdAt": seed["createdAt"], "updatedAt": seed["updatedAt"], "deletedAt": null});
                    insert_comment.execute(params![
                        id,
                        number as i64,
                        sequence as i64,
                        authority_key,
                        serde_json::to_string(&comment)?
                    ])?;
                }
            }
            Ok(())
        })
        .unwrap();

    let explain = |database: &Connection, sql: &str, values: &[&dyn rusqlite::ToSql]| {
        let mut statement = database.prepare(sql)?;
        let mut rows = statement.query(values)?;
        let mut plan = Vec::new();
        while let Some(row) = rows.next()? {
            plan.push(row.get::<_, String>(3)?);
        }
        Ok::<_, rusqlite::Error>(plan.join(" "))
    };
    let project: [&dyn rusqlite::ToSql; 2] = [&"Project-1", &"open"];
    let assignee: [&dyn rusqlite::ToSql; 1] = [&"user:local"];
    let plans = store
        .read(|database| {
            Ok([
                explain(
                    database,
                    "EXPLAIN QUERY PLAN SELECT * FROM tickets WHERE project=? AND status=? ORDER BY number DESC LIMIT 50",
                    &project,
                )?,
                explain(
                    database,
                    "EXPLAIN QUERY PLAN SELECT * FROM tickets WHERE assignee_key=? ORDER BY number DESC LIMIT 50",
                    &assignee,
                )?,
            ])
        })
        .unwrap();
    assert!(plans[0].contains("tickets_project_status"), "{}", plans[0]);
    assert!(plans[1].contains("tickets_assignee"), "{}", plans[1]);

    let authority = caller(None).authority;
    let mut list_times = Vec::new();
    let mut detail_times = Vec::new();
    for iteration in 0..21 {
        let started = Instant::now();
        let page = tickets
            .list(&json!({"project": "Project-1", "status": "open"}))
            .unwrap();
        let list_elapsed = started.elapsed();
        assert_eq!(page.items.len(), 50);
        assert!(page.next_before_number.is_some());
        assert!(page.items.iter().all(|item| item.comment_count == 5));
        let started = Instant::now();
        let detail = tickets
            .read(&json!({"ticketId": "G-10000"}), &authority)
            .unwrap();
        let detail_elapsed = started.elapsed();
        assert_eq!(detail.comments.items.len(), 5);
        if iteration > 0 {
            list_times.push(list_elapsed);
            detail_times.push(detail_elapsed);
        }
    }
    let p95 = |times: &mut Vec<Duration>| {
        times.sort();
        times[18].as_millis()
    };
    println!(
        "Tickets synthetic read p95: list {}ms; detail {}ms.",
        p95(&mut list_times),
        p95(&mut detail_times)
    );
}
