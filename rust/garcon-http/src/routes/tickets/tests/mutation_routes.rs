use garcon_base::ticket_error::ticket_error_policy;
use garcon_contract::{
    error_codes::ERROR_CODES,
    ticket_commands::{parse_markup_ticket_mutation_payload, parse_ticket_mutation_payload},
    ticket_responses::parse_ticket_page,
    tickets::{TICKET_LIMITS, TicketErrorCode, TicketSource},
};
use garcon_stores::tickets::contracts::markup_ticket_context;

use crate::json_route::unknown_error_response;

use super::*;

const CHAT: &str = "1000000000000001";
const MUTATE: &str = "/api/v1/tickets/mutate";
const LIST: &str = "/api/v1/tickets";

struct Fixture {
    root: tempfile::TempDir,
    chat_exists: Rc<Cell<bool>>,
    enabled: Rc<Cell<bool>>,
    runtime: Rc<TicketRuntime>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let chat_exists = Rc::new(Cell::new(true));
        let enabled = Rc::new(Cell::new(true));
        let runtime = Self::open(root.path(), &chat_exists, &enabled);
        Self {
            root,
            chat_exists,
            enabled,
            runtime,
        }
    }

    fn open(
        path: &Path,
        chat_exists: &Rc<Cell<bool>>,
        enabled: &Rc<Cell<bool>>,
    ) -> Rc<TicketRuntime> {
        let chat_exists = chat_exists.clone();
        let enabled = enabled.clone();
        Rc::new(initialize_tickets(
            path,
            TicketServiceOptions {
                chat_exists: Some(Rc::new(move |id| id == CHAT && chat_exists.get())),
                commands_enabled: Rc::new(move || enabled.get()),
                on_invalidated: None,
                clock: Rc::new(garcon_js::ManualClock::new(1_735_776_000_000)),
            },
        ))
    }

    fn reopen(&mut self) {
        self.runtime.close();
        self.runtime = Self::open(self.root.path(), &self.chat_exists, &self.enabled);
    }

    fn request(&self, sequence: u32, payload: Value, declared: bool) -> Value {
        let mut body = json!({
            "requestId":format!("00000000-0000-4000-8000-{sequence:012}"),
            "expectedStoreId":self.runtime.service().unwrap().store_id(),
            "payload":payload,
        });
        if declared {
            body["fromChatId"] = json!(CHAT);
        }
        body
    }

    async fn send(&self, body: &Value, principal: ServerPrincipal) -> (StatusCode, Value) {
        let routes = create_ticket_routes(&self.runtime);
        let (status, bytes) = call(
            &routes[MUTATE][&Method::POST],
            Method::POST,
            MUTATE,
            body.to_string().into(),
            Some(principal),
            None,
        )
        .await;
        (status, garcon_js::json::from_slice(&bytes).unwrap())
    }

    async fn create(&self, number: u32, input: Value) -> Value {
        let (status, result) = self
            .send(
                &self.request(number, json!({"action":"create","input":input}), false),
                ServerPrincipal::Local,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{result}");
        result
    }
}

fn synthetic_ticket() -> Value {
    json!({"title":"Synthetic ticket","project":"Frozen"})
}

#[tokio::test]
async fn keeps_observed_authority_separate_from_declared_chat_provenance() {
    let f = Fixture::new();
    let created = f.create(1, synthetic_ticket()).await;
    let id = created["ticket"]["id"].as_str().unwrap();
    let payload = json!({"action":"comment","ticketId":id,"body":"Observed chat comment"});
    let service = f.runtime.service().unwrap();
    let context = markup_ticket_context(
        service.store_id().into(),
        TicketSource {
            chat_id: CHAT.into(),
            transcript_view_id: "synthetic-view".into(),
            ordinal: 1,
        },
        "observed",
        &parse_markup_ticket_mutation_payload(&payload).unwrap(),
    )
    .unwrap();
    let observed = service
        .execute(parse_ticket_mutation_payload(&payload).unwrap(), context)
        .unwrap()
        .comment
        .unwrap();

    let (status, edit) = f
        .send(
            &f.request(
                2,
                json!({"action":"comment-edit","ticketId":id,
        "commentId":observed.id,"expectedRevision":1,"body":"Forged edit"}),
                true,
            ),
            ServerPrincipal::Local,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{edit}");
    assert_eq!(edit["errorCode"], "TICKET_FORBIDDEN");
    let mut spoofed = f.request(3, payload.clone(), false);
    spoofed["actor"] = json!({"kind":"chat","chatId":CHAT});
    assert_eq!(
        f.send(&spoofed, ServerPrincipal::Local).await.0,
        StatusCode::BAD_REQUEST
    );

    let (status, written) = f
        .send(
            &f.request(
                4,
                json!({"action":"comment","ticketId":id,"body":"Human comment"}),
                true,
            ),
            ServerPrincipal::Authenticated {
                owner_key: "synthetic-user".into(),
                username: "synthetic-user".into(),
                expires_at_ms: u64::MAX,
                credential_revision: 1,
                session_id: "synthetic-session".into(),
            },
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{written}");
    assert_eq!(
        written["comment"]["author"],
        json!({
            "kind":"user","username":"synthetic-user","principalMode":"authenticated","declaredChatId":CHAT,
        })
    );
}

#[tokio::test]
async fn returns_the_original_create_after_restart_and_declared_chat_deletion_while_current_settings_still_gate_it()
 {
    let mut f = Fixture::new();
    let request = f.request(
        1,
        json!({"action":"create","input":synthetic_ticket()}),
        true,
    );
    let created = f.send(&request, ServerPrincipal::Local).await;
    assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
    f.chat_exists.set(false);
    f.reopen();
    assert_eq!(f.send(&request, ServerPrincipal::Local).await, created);
    f.enabled.set(false);
    let (status, disabled) = f.send(&request, ServerPrincipal::Local).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{disabled}");
    assert_eq!(disabled["errorCode"], "TICKET_COMMANDS_DISABLED");
    f.enabled.set(true);
    assert_eq!(f.send(&request, ServerPrincipal::Local).await, created);
    assert_eq!(
        f.runtime
            .service()
            .unwrap()
            .list(&json!({}))
            .unwrap()
            .items
            .len(),
        1
    );
}

#[tokio::test]
async fn rejects_an_old_store_identity_even_if_the_replacement_contains_the_same_ticket_and_revision()
 {
    let mut f = Fixture::new();
    let created = f.create(1, synthetic_ticket()).await;
    let request = f.request(
        2,
        json!({"action":"update","ticketId":created["ticket"]["id"],
        "expectedRevision":1,"patch":{"title":"Stale request"}}),
        false,
    );
    f.runtime.close();
    std::fs::rename(
        f.root.path().join("tickets.sqlite"),
        f.root.path().join("tickets.saved.sqlite"),
    )
    .unwrap();
    f.reopen();
    let replacement = f.create(1, synthetic_ticket()).await;
    assert_eq!(replacement["ticket"]["id"], created["ticket"]["id"]);
    assert_eq!(
        replacement["ticket"]["revision"],
        created["ticket"]["revision"]
    );
    assert_ne!(replacement["storeId"], created["storeId"]);
    let (status, stale) = f.send(&request, ServerPrincipal::Local).await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    assert_eq!(stale["errorCode"], "TICKET_STORE_CHANGED");
    let items = f.runtime.service().unwrap().list(&json!({})).unwrap().items;
    assert_eq!(items[0].title, "Synthetic ticket");
}

#[tokio::test]
async fn returns_conflict_snapshots_and_typed_policies_without_raw_storage_errors() {
    let f = Fixture::new();
    let created = f.create(1, synthetic_ticket()).await;
    let request = f.request(
        2,
        json!({"action":"update","ticketId":created["ticket"]["id"],
        "expectedRevision":9,"patch":{"title":"Stale"}}),
        false,
    );
    let (status, conflict) = f.send(&request, ServerPrincipal::Local).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["currentTicket"], created["ticket"]);
    for (registered, code) in ERROR_CODES.iter().filter_map(|&error| {
        TicketErrorCode::try_from(error)
            .ok()
            .map(|code| (error, code))
    }) {
        let policy = ticket_error_policy(code);
        let error = ticket_error(registered, "Synthetic domain error");
        for reply in [
            ticket_error_response(error.as_ref()),
            unknown_error_response(error.as_ref()),
        ] {
            let reply = reply.unwrap();
            assert_eq!(reply.status().as_u16(), policy.status, "{registered}");
            let bytes = reply.body().as_ref().expect("error JSON");
            let body: Value = garcon_js::json::from_slice(bytes).unwrap();
            assert_eq!(body["errorCode"], registered.as_str());
            assert_eq!(body["retryable"], policy.retryable);
        }
    }
    let error = std::io::Error::other("PRIVATE DATABASE PATH");
    let reply = ticket_error_response(&error).unwrap();
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = reply.body().as_ref().expect("error JSON");
    assert!(!str::from_utf8(bytes).unwrap().contains("PRIVATE"));
}

#[tokio::test]
async fn packs_a_requested_100_escape_heavy_summaries_into_legal_pages_without_skipped_records() {
    let f = Fixture::new();
    let labels: Vec<_> = (0..20)
        .map(|index| format!("{index}{}", "\u{10348}".repeat(62)))
        .collect();
    let input =
        json!({"title":"\u{10348}".repeat(240),"project":"\"".repeat(4096),"labels":labels});
    for index in 1..=100 {
        f.create(index, input.clone()).await;
    }
    let mut numbers = Vec::new();
    let mut cursor = None;
    let routes = create_ticket_routes(&f.runtime);
    loop {
        let suffix = match cursor {
            None => String::new(),
            Some(before) => format!("&beforeNumber={before}&expectedCollectionRevision=100"),
        };
        let (status, bytes) = call(
            &routes[LIST][&Method::GET],
            Method::GET,
            &format!("{LIST}?limit=100{suffix}"),
            Bytes::new(),
            Some(ServerPrincipal::Local),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(bytes.len() <= TICKET_LIMITS.http_bytes);
        let page = parse_ticket_page(&garcon_js::json::from_slice(&bytes).unwrap()).unwrap();
        assert!((1..100).contains(&page.items.len()));
        numbers.extend(page.items.iter().map(|ticket| ticket.number));
        assert!(numbers.len() <= 100);
        cursor = page.next_before_number;
        if cursor.is_none() {
            break;
        }
    }
    assert!(numbers.into_iter().eq((1..=100).rev()));
}
