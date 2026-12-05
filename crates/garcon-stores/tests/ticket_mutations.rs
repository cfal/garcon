//! Ports the workflow, comment and relationship tests of
//! `legacy/server/controller/tickets/__tests__/{service,comments,relationships}.test.js`.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
};

use garcon_base::ticket_error::{TicketDomainError, validate_ticket_input};
use garcon_contract::{
    error_codes::ErrorCode,
    ticket_commands::{
        HttpTicketMutationRequest, parse_http_ticket_mutation_request,
        parse_markup_ticket_mutation_payload, parse_ticket_mutation_payload,
    },
    ticket_validation::{parse_ticket_assignee_query, ticket_actor, ticket_owner},
    tickets::{
        Ticket, TicketActor, TicketAssignee, TicketChatProvenance, TicketCommentView, TicketOwner,
        TicketResolution, TicketSource, TicketStatus, TicketWriteResult,
    },
};
use garcon_js::{ManualClock, date_parse::date_parse};
use garcon_stores::tickets::{
    contracts::{
        TicketAuthority, TicketCaller, TicketPrincipal, derive_ticket_caller,
        markup_ticket_context, ticket_authority_key,
    },
    service::TicketServiceOptions,
    store::TicketStoreOptions,
};
use serde_json::{Value, json};

#[path = "support/ticket_records.rs"]
mod ticket_records;
#[path = "support/ticket_service.rs"]
mod ticket_service;
use ticket_service::TestTicketService as TicketService;
use tokio_util::sync::CancellationToken;

const CHAT_ID: &str = "1000000000000001";
const OTHER_CHAT_ID: &str = "1000000000000002";
const VIEW_ID: &str = "22222222-2222-4222-8222-222222222222";

type Mutation = Result<TicketWriteResult, Box<dyn Error>>;

fn code(error: &(dyn Error + 'static)) -> ErrorCode {
    error
        .downcast_ref::<TicketDomainError>()
        .unwrap()
        .code
        .into()
}

fn merge(target: &mut Value, extra: Value) {
    for (key, value) in extra.as_object().unwrap() {
        target[key] = value.clone();
    }
}

fn options(
    chats: Rc<RefCell<Vec<&'static str>>>,
    commands_enabled: Rc<Cell<bool>>,
    invalidations: Rc<RefCell<Vec<u64>>>,
    listener_failure: Rc<Cell<bool>>,
    clock: Rc<ManualClock>,
) -> TicketServiceOptions {
    TicketServiceOptions {
        chat_exists: Rc::new(move |id| chats.borrow().contains(&id)),
        commands_enabled: Rc::new(move || commands_enabled.get()),
        on_invalidated: Some(Rc::new(move |revision| {
            if listener_failure.get() {
                return Err("Synthetic listener failure".into());
            }
            invalidations.borrow_mut().push(revision);
            Ok(())
        })),
        clock,
    }
}

/// The original's `ticketFixture()`: one store, two declared chats and the local principal.
struct Fixture {
    root: tempfile::TempDir,
    tickets: TicketService,
    chats: Rc<RefCell<Vec<&'static str>>>,
    commands_enabled: Rc<Cell<bool>>,
    invalidations: Rc<RefCell<Vec<u64>>>,
    listener_failure: Rc<Cell<bool>>,
    clock: Rc<ManualClock>,
    requests: u64,
    sent: Vec<HttpTicketMutationRequest>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let chats = Rc::new(RefCell::new(vec![CHAT_ID, OTHER_CHAT_ID]));
        let commands_enabled = Rc::new(Cell::new(true));
        let invalidations = Rc::new(RefCell::new(Vec::new()));
        let listener_failure = Rc::new(Cell::new(false));
        let clock = Rc::new(ManualClock::new(
            date_parse("2026-01-01T00:00:00.000Z").unwrap(),
        ));
        let tickets = TicketService::new(
            root.path(),
            TicketStoreOptions::default(),
            options(
                chats.clone(),
                commands_enabled.clone(),
                invalidations.clone(),
                listener_failure.clone(),
                clock.clone(),
            ),
        );
        Self {
            tickets,
            root,
            chats,
            commands_enabled,
            invalidations,
            listener_failure,
            clock,
            requests: 0,
            sent: Vec::new(),
        }
    }

    fn call(&mut self, payload: Value, from_chat: Option<&str>) -> Mutation {
        self.requests += 1;
        let request = request(self.tickets.store_id(), self.requests, payload, from_chat);
        self.sent.push(request.clone());
        self.send(request)
    }

    fn send(&self, request: HttpTicketMutationRequest) -> Mutation {
        let from_chat = request.from_chat_id.as_deref();
        let caller = derive_ticket_caller(TicketPrincipal::Local, from_chat)?;
        self.tickets
            .execute_http(request, caller, &CancellationToken::new())
    }

    fn retry(&self, number: u64) -> Mutation {
        self.send(self.sent[number as usize - 1].clone())
    }

    fn call_as(&mut self, caller: TicketCaller, payload: Value) -> (u64, Mutation) {
        self.requests += 1;
        let request = request(self.tickets.store_id(), self.requests, payload, None);
        self.sent.push(request.clone());
        let number = self.requests;
        (
            number,
            self.tickets
                .execute_http(request, caller, &CancellationToken::new()),
        )
    }

    fn retry_as(&self, number: u64, caller: TicketCaller) -> Mutation {
        self.tickets.execute_http(
            self.sent[number as usize - 1].clone(),
            caller,
            &CancellationToken::new(),
        )
    }

    fn drop_chat(&self, id: &str) {
        self.chats.borrow_mut().retain(|chat| *chat != id);
    }

    fn write(&mut self, payload: Value) -> TicketWriteResult {
        self.call(payload, None).unwrap()
    }

    fn create_with(&mut self, input: Value) -> Mutation {
        let mut payload = json!({"action":"create","input":{"title":"Synthetic ticket","project":"Test project"}});
        merge(&mut payload["input"], input);
        self.call(payload, None)
    }

    fn create(&mut self, input: Value) -> TicketWriteResult {
        self.create_with(input).unwrap()
    }

    fn change<D>(&mut self, ticket: &Ticket<D>, action: &str, extra: Value) -> Mutation {
        let mut payload =
            json!({"action": action, "ticketId": ticket.id, "expectedRevision": ticket.revision});
        merge(&mut payload, extra);
        self.call(payload, None)
    }

    fn link(&mut self, source: &str, target: &str, kind: &str, action: &str) -> Mutation {
        let source = self.current(source);
        let target = self.current(target);
        self.call(
            json!({"action": action, "ticketId": source.id, "expectedRevision": source.revision,
                "targetId": target.id, "targetRevision": target.revision, "kind": kind}),
            None,
        )
    }

    fn markup(&mut self, payload: Value, reference: &str) -> Mutation {
        let normalized = parse_markup_ticket_mutation_payload(&payload)?;
        let context = markup_ticket_context(
            self.tickets.store_id().into(),
            TicketSource {
                chat_id: CHAT_ID.into(),
                transcript_view_id: VIEW_ID.into(),
                ordinal: 1,
            },
            reference,
            &normalized,
        )?;
        let raw = serde_json::to_value(&normalized)?;
        let parsed = validate_ticket_input(|| parse_ticket_mutation_payload(&raw))?;
        self.tickets.execute(parsed, context)
    }

    fn current(&self, id: &str) -> Ticket<Option<String>> {
        self.tickets
            .read(&json!({"ticketId": id}), &authority())
            .unwrap()
            .ticket
    }

    fn comments(&self, id: &str, authority: &TicketAuthority) -> Vec<TicketCommentView> {
        self.tickets
            .comments(&json!({"ticketId": id}), authority)
            .unwrap()
            .items
    }

    fn history(&self, id: &str) -> Vec<Value> {
        self.tickets
            .history(&json!({"ticketId": id}))
            .unwrap()
            .items
            .iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .collect()
    }

    fn actions(&self, id: &str) -> Vec<String> {
        self.history(id)
            .iter()
            .map(|event| event["action"].as_str().unwrap().to_owned())
            .collect()
    }

    fn reopen(&mut self) {
        self.tickets.close();
        self.tickets = TicketService::new(
            self.root.path(),
            TicketStoreOptions::default(),
            options(
                self.chats.clone(),
                self.commands_enabled.clone(),
                self.invalidations.clone(),
                self.listener_failure.clone(),
                self.clock.clone(),
            ),
        );
    }
}

fn authority() -> TicketAuthority {
    derive_ticket_caller(TicketPrincipal::Local, None)
        .unwrap()
        .authority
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

#[test]
fn same_owner_open_claim_starts_work_repeated_claim_is_a_no_op() {
    let mut fixture = Fixture::new();
    let created = fixture
        .create(json!({"assignee": {"kind": "user", "ownerKey": "local"}}))
        .ticket;
    let claimed = fixture.change(&created, "claim", json!({})).unwrap();
    assert_eq!(
        (claimed.ticket.status, claimed.ticket.revision),
        (TicketStatus::InProgress, 2)
    );
    assert_eq!(
        fixture.change(&claimed.ticket, "claim", json!({})).unwrap(),
        claimed
    );
    let review = fixture
        .change(
            &claimed.ticket,
            "update",
            json!({"patch": {"status": "in-review"}}),
        )
        .unwrap();
    assert_eq!(
        fixture.change(&review.ticket, "claim", json!({})).unwrap(),
        review
    );
}

#[test]
fn closed_transitions_are_explicit_closed_metadata_and_owner_release_stay_allowed() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    let claimed = fixture.change(&created, "claim", json!({})).unwrap();
    let closed = fixture
        .change(
            &claimed.ticket,
            "close",
            json!({"resolution": "canceled", "comment": "No longer needed."}),
        )
        .unwrap();
    assert_eq!(
        (closed.ticket.status, closed.ticket.resolution),
        (TicketStatus::Closed, Some(TicketResolution::Canceled))
    );
    assert_eq!(
        (closed.ticket.revision, closed.version.collection_revision),
        (3, 3)
    );
    assert_eq!(
        closed.comment.as_ref().unwrap().body.as_deref(),
        Some("No longer needed.")
    );
    let again = fixture
        .change(&closed.ticket, "close", json!({"resolution": "canceled"}))
        .unwrap();
    assert_eq!(
        (again.ticket, again.version),
        (closed.ticket.clone(), closed.version.clone())
    );
    assert!(again.comment.is_none());

    let rollback = fixture.change(
        &closed.ticket,
        "update",
        json!({"patch": {"title": "Must roll back", "status": "open"}}),
    );
    let reclaim = fixture.change(&closed.ticket, "claim", json!({}));
    let reclose = fixture.change(&closed.ticket, "close", json!({"resolution": "done"}));
    for error in [rollback, reclaim, reclose]
        .into_iter()
        .map(|result| result.unwrap_err())
    {
        assert_eq!(code(error.as_ref()), ErrorCode::TICKET_INVALID_TRANSITION);
    }
    let metadata = fixture
        .change(
            &closed.ticket,
            "update",
            json!({"patch": {"title": "Closed title"}}),
        )
        .unwrap();
    let released = fixture
        .change(&metadata.ticket, "release", json!({}))
        .unwrap();
    assert_eq!(
        (released.ticket.status, released.ticket.assignee.clone()),
        (TicketStatus::Closed, None)
    );
    let reopened = fixture
        .change(&released.ticket, "reopen", json!({}))
        .unwrap();
    assert_eq!(
        (reopened.ticket.status, reopened.ticket.resolution),
        (TicketStatus::Open, None)
    );
    assert_eq!(
        fixture.actions(&created.id),
        [
            "created",
            "claimed",
            "closed",
            "comment-added",
            "updated",
            "released",
            "reopened"
        ]
    );
}

#[test]
fn comment_lifecycle_has_its_own_revision_authority_tombstone_and_immutable_history() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    fixture
        .clock
        .set(date_parse("2026-01-02T00:00:00.000Z").unwrap());
    let added = fixture
        .markup(
            json!({"action": "comment", "ticketId": created.id, "body": "Observed comment."}),
            "comment",
        )
        .unwrap();
    assert_eq!(added.ticket, created);
    assert_eq!(added.version.collection_revision, 2);
    let edit = json!({"action": "comment-edit", "ticketId": created.id,
        "commentId": added.comment.as_ref().unwrap().id, "expectedRevision": 1, "body": "Edited comment."});
    assert_eq!(
        code(
            fixture
                .call(edit.clone(), Some(CHAT_ID))
                .unwrap_err()
                .as_ref()
        ),
        ErrorCode::TICKET_FORBIDDEN
    );
    let chat = TicketAuthority::Chat {
        chat_id: CHAT_ID.into(),
    };
    assert!(!fixture.comments(&created.id, &authority())[0].can_edit);
    assert!(fixture.comments(&created.id, &chat)[0].can_edit);
    let edited = fixture.markup(edit.clone(), "edit").unwrap();
    let comment = edited.comment.clone().unwrap();
    assert_eq!(
        (comment.revision, comment.sequence, comment.body.as_deref()),
        (2, 1, Some("Edited comment."))
    );
    assert_eq!(
        (edited.ticket.revision, edited.ticket.updated_at.clone()),
        (1, created.updated_at.clone())
    );
    assert_eq!(fixture.markup(edit.clone(), "edit").unwrap(), edited);
    assert_eq!(
        code(
            fixture
                .markup(edit.clone(), "stale-edit")
                .unwrap_err()
                .as_ref()
        ),
        ErrorCode::TICKET_COMMENT_REVISION_CONFLICT
    );
    let deleted = fixture
        .markup(
            json!({"action": "comment-delete", "ticketId": created.id, "commentId": comment.id,
                "expectedRevision": 2}),
            "delete",
        )
        .unwrap();
    let tombstone = deleted.comment.clone().unwrap();
    assert_eq!((tombstone.body.clone(), tombstone.revision), (None, 3));
    assert!(!fixture.comments(&created.id, &chat)[0].can_edit);
    assert_eq!(
        fixture.tickets.list(&json!({})).unwrap().items[0].comment_count,
        0
    );
    let restore = json!({"action": "comment-edit", "ticketId": created.id, "commentId": comment.id,
        "expectedRevision": 3, "body": "Edited comment."});
    assert_eq!(
        code(fixture.markup(restore, "restore").unwrap_err().as_ref()),
        ErrorCode::TICKET_INVALID_TRANSITION
    );
    let again = fixture
        .markup(
            json!({"action": "comment-delete", "ticketId": created.id, "commentId": comment.id,
                "expectedRevision": 3}),
            "delete-again",
        )
        .unwrap();
    assert_eq!(again, deleted);
    let history = fixture.history(&created.id);
    assert_eq!(
        history
            .iter()
            .map(|event| event["action"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "created",
            "comment-added",
            "comment-edited",
            "comment-removed"
        ]
    );
    assert_eq!(history[2]["before"], "Observed comment.");
    assert_eq!(history[2]["after"], "Edited comment.");
    assert_eq!(history[2]["source"]["chatId"], CHAT_ID);
    assert_eq!(history[2]["source"]["ordinal"], 1);
    assert_eq!(history[3]["before"], "Edited comment.");
    assert_eq!(history[3]["after"], Value::Null);
}

#[test]
fn blocking_links_update_both_endpoints_once_and_reject_cycles_atomically() {
    let mut fixture = Fixture::new();
    let a = fixture.create(json!({})).ticket;
    let b = fixture.create(json!({})).ticket;
    let linked = fixture.link(&a.id, &b.id, "blocks", "link").unwrap();
    assert_eq!(
        (
            linked.ticket.revision,
            linked.related_ticket.as_ref().unwrap().revision
        ),
        (2, 2)
    );
    assert_eq!(linked.version.collection_revision, 3);
    assert_eq!(
        fixture.link(&a.id, &b.id, "blocks", "link").unwrap(),
        linked
    );
    assert_eq!(
        code(
            fixture
                .link(&b.id, &a.id, "blocks", "link")
                .unwrap_err()
                .as_ref()
        ),
        ErrorCode::TICKET_RELATIONSHIP_CYCLE
    );
    fixture.link(&a.id, &b.id, "related", "link").unwrap();
    assert_eq!(fixture.actions(&a.id), ["created", "linked", "linked"]);
    let stale = fixture.call(
        json!({"action": "unlink", "ticketId": a.id, "expectedRevision": 3,
            "targetId": b.id, "targetRevision": b.revision, "kind": "blocks"}),
        None,
    );
    assert_eq!(
        code(stale.unwrap_err().as_ref()),
        ErrorCode::TICKET_REVISION_CONFLICT
    );
    let removed = fixture.link(&a.id, &b.id, "blocks", "unlink").unwrap();
    assert_eq!(
        fixture.link(&a.id, &b.id, "blocks", "unlink").unwrap(),
        removed
    );
}

#[test]
fn related_links_are_undirected_and_may_form_cycles_never_self_links() {
    let mut fixture = Fixture::new();
    let a = fixture.create(json!({})).ticket;
    let b = fixture.create(json!({})).ticket;
    let c = fixture.create(json!({})).ticket;
    fixture.link(&a.id, &b.id, "related", "link").unwrap();
    fixture.link(&b.id, &c.id, "related", "link").unwrap();
    fixture.link(&c.id, &a.id, "related", "link").unwrap();
    let before = fixture.invalidations.borrow().len();
    fixture.link(&b.id, &a.id, "related", "link").unwrap();
    assert_eq!(fixture.invalidations.borrow().len(), before);
    // A related link is stored once, from the lower number to the higher one, whichever side asked.
    let related = |id: &str| {
        let mut links: Vec<_> = fixture
            .tickets
            .read(&json!({"ticketId": id}), &authority())
            .unwrap()
            .links
            .iter()
            .map(|link| (link.source_id.clone(), link.target_id.clone()))
            .collect();
        links.sort();
        links
    };
    assert_eq!(related(&a.id).len(), 2);
    assert_eq!(
        related(&a.id),
        [(a.id.clone(), b.id.clone()), (a.id.clone(), c.id.clone())]
    );
    assert_eq!(
        related(&b.id),
        [(a.id.clone(), b.id.clone()), (b.id.clone(), c.id.clone())]
    );
    assert_eq!(
        related(&c.id),
        [(a.id.clone(), c.id.clone()), (b.id.clone(), c.id.clone())]
    );
    assert_eq!(
        code(
            fixture
                .link(&a.id, &a.id, "related", "link")
                .unwrap_err()
                .as_ref()
        ),
        ErrorCode::TICKET_RELATIONSHIP_CYCLE
    );
}

#[test]
fn concurrent_claimants_have_one_winner_without_partial_history() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    let payload = json!({"action":"claim","ticketId":created.id,"expectedRevision":1});
    let first = fixture.call(payload.clone(), Some(CHAT_ID));
    let second = fixture.call(payload, Some(OTHER_CHAT_ID));
    assert!(first.is_ok() && second.is_err());
    let ticket = fixture.current(&created.id);
    assert_eq!(
        ticket.assignee,
        Some(TicketOwner::Chat {
            chat_id: CHAT_ID.into()
        })
    );
    for error in [
        fixture.change(&ticket, "release", json!({})),
        fixture.change(&ticket, "claim", json!({})),
    ]
    .into_iter()
    .map(|result| result.unwrap_err())
    {
        assert_eq!(code(error.as_ref()), ErrorCode::TICKET_ALREADY_CLAIMED);
    }
    let updated = fixture
        .change(&ticket, "update", json!({"patch": {"assignee": null}}))
        .unwrap();
    assert_eq!(updated.ticket.assignee, None);
    assert_eq!(
        fixture.actions(&created.id),
        ["created", "claimed", "updated"]
    );
}

#[test]
fn rejects_forged_user_assignment_from_markup_and_foreign_users_from_http() {
    let mut fixture = Fixture::new();
    let forged = fixture.markup(
        json!({"action": "create", "input": {"title": "Bad", "project": "Project",
            "assignee": {"kind": "user", "ownerKey": "local"}}}),
        "bad",
    );
    let foreign =
        fixture.create_with(json!({"assignee": {"kind": "user", "ownerKey": "someone-else"}}));
    for error in [forged, foreign]
        .into_iter()
        .map(|result| result.unwrap_err())
    {
        assert_eq!(code(error.as_ref()), ErrorCode::TICKET_VALIDATION_FAILED);
    }
    assert!(fixture.tickets.list(&json!({})).unwrap().items.is_empty());
}

#[test]
fn no_op_writes_retain_retry_results_but_add_no_revisions_or_activity() {
    let mut fixture = Fixture::new();
    let first = fixture.create(json!({}));
    assert_eq!(
        fixture
            .change(
                &first.ticket,
                "update",
                json!({"patch": {"title": first.ticket.title}})
            )
            .unwrap(),
        first
    );
    for action in ["release", "reopen"] {
        assert_eq!(
            fixture.change(&first.ticket, action, json!({})).unwrap(),
            first
        );
    }
    assert_eq!(fixture.history(&first.ticket.id).len(), 1);
    assert_eq!(*fixture.invalidations.borrow(), [1u64]);
}

#[test]
fn persists_exact_domain_state_and_original_retries_across_restart_and_later_edits() {
    let mut fixture = Fixture::new();
    let first = fixture.write(
        json!({"action":"create","input":{"title":"Original","project":"Release / arbitrary"}}),
    );
    let latest = fixture
        .change(
            &first.ticket,
            "update",
            json!({"patch": {"title": "Current", "project": "New grouping"}}),
        )
        .unwrap();
    fixture.reopen();
    assert_eq!(fixture.retry(1).unwrap(), first);
    let current = fixture.current(&first.ticket.id);
    assert_eq!(
        (
            current.title.as_str(),
            current.project.as_str(),
            current.revision
        ),
        ("Current", "New grouping", latest.ticket.revision)
    );
    assert_eq!(*fixture.invalidations.borrow(), [1u64, 2]);
    let mut changed = fixture.sent[0].clone();
    changed.payload = parse_ticket_mutation_payload(
        &json!({"action":"create","input":{"title":"Changed","project":"Release / arbitrary"}}),
    )
    .unwrap();
    let error = fixture
        .tickets
        .execute_http(
            changed,
            derive_ticket_caller(TicketPrincipal::Local, None).unwrap(),
            &CancellationToken::new(),
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_REQUEST_CONFLICT);
}

const EXECUTOR_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

fn executor() -> TicketCaller {
    derive_ticket_caller(
        TicketPrincipal::Executor {
            executor_id: EXECUTOR_ID,
        },
        None,
    )
    .unwrap()
}

fn ids(fixture: &Fixture, query: Value) -> Vec<String> {
    fixture
        .tickets
        .list(&query)
        .unwrap()
        .items
        .into_iter()
        .map(|ticket| ticket.id)
        .collect()
}

#[test]
fn checks_store_before_retry_identity_and_writes() {
    let mut fixture = Fixture::new();
    fixture
        .call(
            json!({"action":"create","input":{"title":"Ticket","project":"Project"}}),
            None,
        )
        .unwrap();

    let mut other = fixture.sent[0].clone();
    other.expected_store_id = uuid::Uuid::new_v4().to_string();
    let error = fixture.send(other).unwrap_err();

    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_STORE_CHANGED);
    assert_eq!(ids(&fixture, json!({})).len(), 1);
}

#[test]
fn retry_lookup_precedes_deleted_chat_existence_but_not_current_settings() {
    let mut fixture = Fixture::new();
    let first = fixture
        .call(
            json!({"action":"create","input":{"title":"Declared","project":"Project"}}),
            Some(CHAT_ID),
        )
        .unwrap();
    fixture.drop_chat(CHAT_ID);
    assert_eq!(fixture.retry(1).unwrap(), first);

    fixture.commands_enabled.set(false);
    let error = fixture.retry(1).unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_COMMANDS_DISABLED);
    fixture.commands_enabled.set(true);
    assert_eq!(fixture.retry(1).unwrap(), first);

    let error = fixture
        .call(
            json!({"action":"comment","ticketId":first.ticket.id,"body":"New"}),
            Some(CHAT_ID),
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_CHAT_NOT_FOUND);
    assert_eq!(ids(&fixture, json!({})).len(), 1);
}

#[test]
fn disabled_commands_leave_human_management_available_and_retain_tickets_after_source_deletion() {
    let mut fixture = Fixture::new();
    fixture.commands_enabled.set(false);
    let first = fixture.create(json!({})).ticket;
    let error = fixture
        .markup(
            json!({"action":"claim","ticketId":first.id,"expectedRevision":1}),
            "claim",
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_COMMANDS_DISABLED);

    fixture.commands_enabled.set(true);
    let second = fixture
        .markup(
            json!({"action":"create","input":{"title":"Observed","project":"Project"}}),
            "create",
        )
        .unwrap();
    assert_eq!(
        second.ticket.created_by,
        TicketActor::Chat {
            chat_id: CHAT_ID.into(),
            provenance: TicketChatProvenance::Observed,
        }
    );
    fixture.drop_chat(CHAT_ID);
    assert_eq!(ids(&fixture, json!({})).len(), 2);
}

#[test]
fn cancellation_is_before_effects_and_postcommit_listener_failure_cannot_undo_success() {
    let mut fixture = Fixture::new();
    let cancelled = request(
        fixture.tickets.store_id(),
        1,
        json!({"action":"create","input":{"title":"Not created","project":"Project"}}),
        None,
    );
    let token = CancellationToken::new();
    token.cancel();
    assert!(
        fixture
            .tickets
            .execute_http(
                cancelled,
                derive_ticket_caller(TicketPrincipal::Local, None).unwrap(),
                &token
            )
            .is_err()
    );
    assert!(ids(&fixture, json!({})).is_empty());

    fixture.listener_failure.set(true);
    let created = fixture.create(json!({}));
    assert!(created.success);
    assert_eq!(ids(&fixture, json!({})), [created.ticket.id]);
}

#[test]
fn comment_append_retries_after_restart_do_not_duplicate_content_or_events() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    let first = fixture
        .call(
            json!({"action":"comment","ticketId":created.id,"body":"Exactly once."}),
            None,
        )
        .unwrap();
    fixture.reopen();
    assert_eq!(fixture.retry(2).unwrap(), first);
    assert_eq!(fixture.comments(&created.id, &authority()).len(), 1);
    assert_eq!(fixture.history(&created.id).len(), 2);
    assert_eq!(
        fixture.tickets.list(&json!({})).unwrap().items[0].comment_count,
        1
    );
}

#[test]
fn comment_paging_is_gap_free_and_rejects_changed_mutable_projections() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    for index in 0..7 {
        fixture.write(json!({"action":"comment","ticketId":created.id,
            "body":format!("Comment {index}")}));
    }
    let authority = authority();
    let mut page = fixture
        .tickets
        .read(
            &json!({"ticketId": created.id, "commentLimit": 2}),
            &authority,
        )
        .unwrap();
    let mut sequences: Vec<u64> = page
        .comments
        .items
        .iter()
        .map(|item| item.comment.sequence)
        .collect();
    while let Some(before) = page.comments.next_before_sequence {
        page = fixture
            .tickets
            .read(
                &json!({"ticketId": created.id, "commentLimit": 2, "beforeCommentSequence": before,
                    "expectedCollectionRevision": page.version.collection_revision}),
                &authority,
            )
            .unwrap();
        sequences.extend(page.comments.items.iter().map(|item| item.comment.sequence));
    }
    sequences.sort();
    assert_eq!(sequences, [1, 2, 3, 4, 5, 6, 7]);

    let first = fixture
        .tickets
        .comments(&json!({"ticketId": created.id, "limit": 2}), &authority)
        .unwrap();
    fixture.write(json!({"action":"comment","ticketId":created.id,"body":"Later comment"}));
    let error = fixture
        .tickets
        .comments(
            &json!({"ticketId": created.id, "limit": 2,
                "beforeSequence": first.next_before_sequence,
                "expectedCollectionRevision": first.version.collection_revision}),
            &authority,
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_COLLECTION_CHANGED);
}

#[test]
fn history_continuation_remains_valid_while_unrelated_and_newer_activity_append() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;
    for index in 0..4 {
        fixture.write(json!({"action":"comment","ticketId":created.id,
            "body":format!("Comment {index}")}));
    }
    let first = fixture
        .tickets
        .history(&json!({"ticketId": created.id, "limit": 2}))
        .unwrap();
    fixture.create(json!({}));
    fixture.write(json!({"action":"comment","ticketId":created.id,"body":"New event"}));
    let second = fixture
        .tickets
        .history(&json!({"ticketId": created.id, "limit": 100,
            "beforeSequence": first.next_before_sequence}))
        .unwrap();
    let mut sequences: Vec<u64> = first
        .items
        .iter()
        .chain(&second.items)
        .map(|event| event.base.sequence)
        .collect();
    sequences.sort();
    assert_eq!(sequences, [1, 2, 3, 4, 5]);
}

#[test]
fn canceled_blockers_stay_unresolved_until_done_or_unlinked_readiness_remains_discovery_only() {
    let mut fixture = Fixture::new();
    let blocker = fixture.create(json!({})).ticket;
    let task = fixture.create(json!({})).ticket;
    fixture
        .link(&blocker.id, &task.id, "blocks", "link")
        .unwrap();
    let blocker = fixture.current(&blocker.id);
    let task = fixture.current(&task.id);
    let ready = |fixture: &Fixture| ids(fixture, json!({"ready": true}));
    let blocked_by = |fixture: &Fixture| {
        fixture
            .tickets
            .list(&json!({}))
            .unwrap()
            .items
            .into_iter()
            .find(|ticket| ticket.id == task.id)
            .unwrap()
            .blocked_by_count
    };
    assert_eq!(ready(&fixture), std::slice::from_ref(&blocker.id));
    assert_eq!(blocked_by(&fixture), 1);

    let canceled = fixture
        .change(&blocker, "close", json!({"resolution": "canceled"}))
        .unwrap();
    assert!(ready(&fixture).is_empty());

    let reopened = fixture
        .change(&canceled.ticket, "reopen", json!({}))
        .unwrap();
    assert_eq!(ready(&fixture), std::slice::from_ref(&blocker.id));
    let claimed = fixture.change(&task, "claim", json!({})).unwrap();
    assert_eq!(claimed.ticket.status, TicketStatus::InProgress);

    fixture
        .change(&reopened.ticket, "close", json!({}))
        .unwrap();
    assert_eq!(blocked_by(&fixture), 0);
}

#[test]
fn executor_authority_attribution_and_default_ownership_remain_distinct_from_a_declared_chat() {
    let executor = executor();
    assert_eq!(
        executor.actor,
        TicketActor::Executor {
            executor_id: EXECUTOR_ID.into(),
            declared_chat_id: None,
        }
    );
    assert_eq!(
        executor.owner,
        TicketOwner::Executor {
            executor_id: EXECUTOR_ID.into()
        }
    );
    let declared = derive_ticket_caller(
        TicketPrincipal::Executor {
            executor_id: EXECUTOR_ID,
        },
        Some(CHAT_ID),
    )
    .unwrap();
    assert_eq!(
        declared.actor,
        TicketActor::Executor {
            executor_id: EXECUTOR_ID.into(),
            declared_chat_id: Some(CHAT_ID.into()),
        }
    );
    assert_eq!(
        declared.owner,
        TicketOwner::Chat {
            chat_id: CHAT_ID.into()
        }
    );
    assert_eq!(
        ticket_authority_key(&declared.authority),
        ticket_authority_key(&executor.authority)
    );
    assert_ne!(
        ticket_authority_key(&executor.authority),
        ticket_authority_key(&authority())
    );
    assert_eq!(
        parse_ticket_assignee_query(&format!("executor:{EXECUTOR_ID}")).unwrap(),
        TicketAssignee::Owner(TicketOwner::Executor {
            executor_id: EXECUTOR_ID.into()
        })
    );
    for invalid in ["local", "worker label", CHAT_ID] {
        assert!(ticket_owner(&json!({"kind": "executor", "executorId": invalid})).is_err());
        assert!(
            ticket_actor(
                &json!({"kind": "executor", "executorId": invalid, "declaredChatId": null})
            )
            .is_err()
        );
    }
    assert!(
        ticket_actor(
            &json!({"kind": "executor", "executorId": EXECUTOR_ID, "declaredChatId": null,
            "provenance": "observed"})
        )
        .is_err()
    );
}

#[test]
fn executor_retries_and_comment_edit_authority_survive_restart_without_deduplicating_another_origin()
 {
    let mut fixture = Fixture::new();
    let payload = json!({"action":"create","input":{"title":"Synthetic executor ticket","project":"Project"}});
    let (number, first) = fixture.call_as(executor(), payload);
    let first = first.unwrap();
    let comment = fixture
        .call_as(
            executor(),
            json!({"action":"comment","ticketId":first.ticket.id,"body":"Synthetic comment"}),
        )
        .1
        .unwrap();
    fixture.reopen();
    assert_eq!(fixture.retry_as(number, executor()).unwrap(), first);
    assert!(fixture.comments(&first.ticket.id, &executor().authority)[0].can_edit);
    assert!(!fixture.comments(&first.ticket.id, &authority())[0].can_edit);
    let error = fixture
        .call(
            json!({"action":"comment-edit","ticketId":first.ticket.id,
                "commentId":comment.comment.as_ref().unwrap().id,
                "expectedRevision":1,"body":"Changed"}),
            None,
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_FORBIDDEN);
    assert_ne!(fixture.retry(number).unwrap().ticket.id, first.ticket.id);
}

#[test]
fn executor_claim_filter_and_release_use_the_executor_identity_and_reject_foreign_assignments() {
    let mut fixture = Fixture::new();
    let created = fixture.create(json!({})).ticket;

    let claimed = fixture
        .call_as(
            executor(),
            json!({"action":"claim","ticketId":created.id,"expectedRevision":1}),
        )
        .1
        .unwrap();
    assert_eq!(
        claimed.ticket.assignee,
        Some(TicketOwner::Executor {
            executor_id: EXECUTOR_ID.into()
        })
    );
    assert_eq!(
        ids(
            &fixture,
            json!({"assignee": {"kind": "executor", "executorId": EXECUTOR_ID}})
        ),
        std::slice::from_ref(&created.id)
    );

    let foreign = uuid::Uuid::new_v4().to_string();
    for assignee in [
        json!({"kind": "user", "ownerKey": "local"}),
        json!({"kind": "executor", "executorId": foreign}),
    ] {
        let error = fixture
            .call_as(
                executor(),
                json!({"action":"update","ticketId":created.id,"expectedRevision":2,
                    "patch": {"assignee": assignee}}),
            )
            .1
            .unwrap_err();
        assert_eq!(code(error.as_ref()), ErrorCode::TICKET_VALIDATION_FAILED);
    }

    let released = fixture
        .call_as(
            executor(),
            json!({"action":"release","ticketId":created.id,"expectedRevision":2}),
        )
        .1
        .unwrap();
    assert_eq!(released.ticket.assignee, None);
}

#[test]
fn parent_cycles_roll_back_fields_and_parent_links_never_imply_blocking() {
    let mut fixture = Fixture::new();
    let parent = fixture.create(json!({})).ticket;
    let child = fixture
        .create(json!({"parentId": parent.id, "project": "Another project"}))
        .ticket;
    assert_eq!(ids(&fixture, json!({"ready": true})).len(), 2);

    let error = fixture
        .change(
            &parent,
            "update",
            json!({"patch": {"parentId": child.id, "title": "Rolled back"}}),
        )
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_RELATIONSHIP_CYCLE);
    assert!(
        ticket_records::same_ticket(&fixture.current(&parent.id), &parent),
        "the cycle must roll back the parent fields"
    );
    let error = fixture
        .create_with(json!({"parentId": "G-999"}))
        .unwrap_err();
    assert_eq!(code(error.as_ref()), ErrorCode::TICKET_NOT_FOUND);

    fixture.change(&parent, "close", json!({})).unwrap();
    assert_eq!(fixture.current(&child.id).status, TicketStatus::Open);
}
