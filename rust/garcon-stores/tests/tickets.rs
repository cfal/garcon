use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
            ticket_fingerprint,
        },
        errors::MissingChatAuthority,
        service::{TicketService, TicketServiceOptions},
        store::{TicketStore, TicketStoreOptions},
    },
};
use rusqlite::Connection;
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
        chat_exists: None,
        commands_enabled: Rc::new(|| true),
        on_invalidated: None,
        clock: Rc::new(ManualClock::new(1_735_776_000_000)),
    }
}

fn service(path: &Path) -> TicketService {
    TicketService::new(
        TicketStore::open(path, TicketStoreOptions::default()).unwrap(),
        options(),
    )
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
            &TicketReadPayload::List { query },
            &caller(None).authority,
            &|value| encoded_size_with_limit(value, 10),
        )
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_RESULT_TOO_LARGE);
}

fn encoded_size_with_limit(value: Value, limit: usize) -> usize {
    let size = serde_json::to_vec(&value).unwrap().len();
    if size > limit {
        TICKET_LIMITS.markup_bytes + 1
    } else {
        size
    }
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
            json!({"action":"comment","ticketId":ticket.id,"body":"x".repeat(5000)}),
        );
    }
    let authority = caller(None).authority;
    let read = |query: Value, limit| {
        let query = parse_ticket_read_query(&query).unwrap();
        tickets.read_command(&TicketReadPayload::Read { query }, &authority, &|value| {
            encoded_size_with_limit(value, limit)
        })
    };
    let mut query = json!({"ticketId":ticket.id});
    let mut sequences = Vec::new();
    loop {
        let TicketResultData::Read(detail) = read(query, 7000).unwrap() else {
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
    let error = read(json!({"ticketId":ticket.id}), 1000).unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_RESULT_TOO_LARGE);
    let TicketResultData::Read(detail) = read(
        json!({"ticketId":ticket.id,"includeDescription":false,"commentLimit":0}),
        1000,
    )
    .unwrap() else {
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

fn oracle(mode: &str, path: &Path) -> Value {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/tickets_oracle.ts");
    let output = std::process::Command::new("bun")
        .arg(script)
        .arg(mode)
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    garcon_js::json::from_slice(&output.stdout).unwrap()
}

#[test]
fn original_and_rust_read_and_write_the_same_ticket_store_and_operation_log() {
    let root = tempfile::tempdir().unwrap();
    let seeded = oracle("seed", root.path());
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

    let observed = oracle("read-and-write", root.path());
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
fn reaches_missing_authority_after_admission_and_operation_lookup_without_consuming_state() {
    let root = tempfile::tempdir().unwrap();
    let chat = "1000000000000001";
    let payload = json!({"action":"create","input":{"project":"project","title":"Seeded","assignee":{"kind":"chat","chatId":chat}}});
    let first = TicketService::new(
        TicketStore::open(root.path(), TicketStoreOptions::default()).unwrap(),
        TicketServiceOptions {
            chat_exists: Some(Rc::new(move |id| id == chat)),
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
    let tickets = TicketService::new(
        TicketStore::open(root.path(), TicketStoreOptions::default()).unwrap(),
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
        assert!(
            tickets
                .execute_http(deferred, caller(from_chat), &signal)
                .unwrap_err()
                .is::<MissingChatAuthority>()
        );
        assert_eq!(database_bytes(root.path()), before);
    }
    assert!(events.borrow().is_empty());
    let next = write(&tickets, 2, create_payload());
    assert_eq!(next.ticket.number, 2);
    assert_eq!(*events.borrow(), [2]);
}

#[test]
fn failed_commit_rolls_back_ticket_comment_activity_and_retry_record_and_fences_the_connection() {
    let root = tempfile::tempdir().unwrap();
    let fail = Rc::new(Cell::new(false));
    let store = TicketStore::open(
        root.path(),
        TicketStoreOptions {
            before_commit: Some(Box::new({
                let flag = fail.clone();
                move || {
                    if flag.get() {
                        Err("synthetic commit failure".into())
                    } else {
                        Ok(())
                    }
                }
            })),
            ..Default::default()
        },
    )
    .unwrap();
    let tickets = TicketService::new(store, options());
    let first = write(&tickets, 1, create_payload());
    let close = request(
        tickets.store_id(),
        2,
        json!({"action":"close","ticketId":"G-1","expectedRevision":1,"comment":"Atomic close"}),
        None,
    );
    let signal = CancellationToken::new();
    fail.set(true);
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

    let reopened = service(root.path());
    let detail = reopened
        .read(&json!({"ticketId":"G-1"}), &caller(None).authority)
        .unwrap();
    assert_eq!(detail.ticket.revision, first.ticket.revision);
    assert!(detail.comments.items.is_empty());
    assert_eq!(
        reopened
            .history(&json!({"ticketId":"G-1"}))
            .unwrap()
            .items
            .len(),
        1
    );
    assert!(
        reopened
            .execute_http(close, caller(None), &signal)
            .unwrap()
            .comment
            .is_some()
    );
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

#[test]
fn exhausted_collection_counter_rolls_back_all_secondary_writes() {
    let root = tempfile::tempdir().unwrap();
    let original = service(root.path());
    write(&original, 1, create_payload());
    original.close();
    Connection::open(root.path().join("tickets.sqlite"))
        .unwrap()
        .execute_batch("UPDATE ticket_meta SET revision=9007199254740990;")
        .unwrap();
    let tickets = service(root.path());
    let request = request(
        tickets.store_id(),
        2,
        json!({"action":"close","ticketId":"G-1","expectedRevision":1,"comment":"Must not survive"}),
        None,
    );
    let error = tickets
        .execute_http(request, caller(None), &CancellationToken::new())
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::TICKET_LIMIT_REACHED);
    let detail = tickets
        .read(&json!({"ticketId":"G-1"}), &caller(None).authority)
        .unwrap();
    assert_eq!(detail.ticket.revision, 1);
    assert!(detail.comments.items.is_empty());
    assert_eq!(
        tickets
            .history(&json!({"ticketId":"G-1"}))
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn fences_a_missing_or_extra_canonical_label_without_repairing_the_database() {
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
fn rejects_unrecognized_storage_without_altering_the_original_journal_or_tables() {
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
    assert!(
        configure_durable_sqlite(&Connection::open_in_memory().unwrap())
            .unwrap_err()
            .to_string()
            .contains("Unsupported SQLite durability configuration.")
    );
}

#[cfg(unix)]
#[test]
fn secures_database_and_sidecars_and_fences_replaced_or_symlinked_files() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("tickets.sqlite");
    let moved = root.path().join("moved.sqlite");
    let actual_error = garcon_stores::private_sqlite::open_private_sqlite_database(&path, || {
        fs::rename(&path, &moved)?;
        Connection::open(&path)?.execute_batch("CREATE TABLE unrelated(value TEXT);")?;
        Ok(())
    })
    .err()
    .unwrap();
    assert_eq!(
        actual_error.to_string(),
        "SQLite database was replaced while opening."
    );
    verify_version_and_journal(&Connection::open(path).unwrap(), 0, "delete");
    verify_version_and_journal(&Connection::open(moved).unwrap(), 0, "delete");

    let trusted = tempfile::tempdir().unwrap();
    let store = TicketStore::open(trusted.path(), TicketStoreOptions::default()).unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let source = trusted.path().join(format!("tickets.sqlite{suffix}"));
        assert_eq!(
            fs::metadata(&source).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&source, fs::Permissions::from_mode(0o666)).unwrap();
        let other = tempfile::tempdir().unwrap();
        symlink(
            &source,
            other.path().join(format!("tickets.sqlite{suffix}")),
        )
        .unwrap();
        assert!(TicketStore::open(other.path(), TicketStoreOptions::default()).is_err());
        assert_eq!(
            fs::metadata(&source).unwrap().permissions().mode() & 0o777,
            0o666
        );
    }
    let reopened = TicketStore::open(trusted.path(), TicketStoreOptions::default()).unwrap();
    assert_eq!(reopened.store_id(), store.store_id());
    for suffix in ["", "-wal", "-shm"] {
        assert_eq!(
            fs::metadata(trusted.path().join(format!("tickets.sqlite{suffix}")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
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
