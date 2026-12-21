use std::{future::poll_fn, task::Poll};

use garcon_contract::{
    error_codes::{ERROR_CODES, ErrorCode},
    ticket_commands::{parse_markup_ticket_mutation_payload, parse_ticket_mutation_payload},
    ticket_responses::parse_ticket_page,
    tickets::{TICKET_LIMITS, Ticket, TicketComment, TicketErrorCode, TicketSource},
};
use garcon_interface::{
    domain_error::DomainError,
    ticket_error::{TicketDomainError, ticket_error_policy},
};
use garcon_stores::tickets::contracts::markup_ticket_context;

use crate::route_error::RouteError;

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
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let chat_exists = Rc::new(Cell::new(true));
        let enabled = Rc::new(Cell::new(true));
        let runtime = Self::open(root.path(), &chat_exists, &enabled).await;
        Self {
            root,
            chat_exists,
            enabled,
            runtime,
        }
    }

    async fn open(
        path: &Path,
        chat_exists: &Rc<Cell<bool>>,
        enabled: &Rc<Cell<bool>>,
    ) -> Rc<TicketRuntime> {
        let chat_exists = chat_exists.clone();
        let enabled = enabled.clone();
        Rc::new(
            initialize_tickets(
                path,
                TicketServiceOptions {
                    chat_exists: Rc::new(move |id| id == CHAT && chat_exists.get()),
                    commands_enabled: Rc::new(move || enabled.get()),
                    on_invalidated: None,
                    clock: Rc::new(garcon_js::ManualClock::new(1_735_776_000_000)),
                },
            )
            .await,
        )
    }

    async fn reopen(&mut self) {
        self.runtime.close().await;
        self.runtime = Self::open(self.root.path(), &self.chat_exists, &self.enabled).await;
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
async fn saturated_ticket_routes_recheck_delegated_authority_and_wake_on_seal() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let routes = create_ticket_routes(&f.runtime);
            let service = f.runtime.service().unwrap();
            let request_signal = CancellationToken::new();
            let mut occupied = Vec::new();
            for _ in 0..32 {
                occupied.push(service.reader(&request_signal, || Ok(())).await.unwrap());
            }

            let granted = Rc::new(Cell::new(true));
            let delegated = || {
                let granted = granted.clone();
                HttpRouteContext::delegated(
                    "11111111-1111-4111-8111-111111111111".into(),
                    move || {
                        if granted.get() {
                            Ok(())
                        } else {
                            Err(DomainError::new(
                                ErrorCode::TICKET_UNAUTHORIZED,
                                "Revoked",
                                403,
                                false,
                            ))
                        }
                    },
                )
            };
            let dispatch = |method: Method, path: &'static str, body: Bytes, context| {
                let url = Url::parse(&format!("http://localhost{path}")).unwrap();
                let request = Request::builder()
                    .method(method.clone())
                    .uri(url.as_str())
                    .body(RequestBody::new(
                        http_body_util::Full::new(body),
                        CancellationToken::new(),
                    ))
                    .unwrap();
                invoke_raw_route(&routes[path][&method], request, url, context)
            };
            let body = Bytes::from(
                f.request(
                    1,
                    json!({"action":"create","input":synthetic_ticket()}),
                    false,
                )
                .to_string(),
            );
            let mut mutate =
                std::pin::pin!(dispatch(Method::POST, MUTATE, body.clone(), delegated()));
            let mut read = std::pin::pin!(dispatch(Method::GET, LIST, Bytes::new(), delegated()));
            poll_fn(|cx| {
                assert!(mutate.as_mut().poll(cx).is_pending());
                assert!(read.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            granted.set(false);
            drop(occupied.pop().unwrap());
            let bound = Duration::from_secs(10);
            let refused = tokio::time::timeout(bound, mutate).await.unwrap().unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            let refused = tokio::time::timeout(bound, read).await.unwrap().unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
            assert!(
                service
                    .reader(&request_signal, || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
            occupied.push(service.reader(&request_signal, || Ok(())).await.unwrap());

            let local = || {
                HttpRouteContext::new(Some(ServerPrincipal::Local), ([127, 0, 0, 1], 12345).into())
            };
            let mut read = std::pin::pin!(dispatch(Method::GET, LIST, Bytes::new(), local(),));
            let mut mutate = std::pin::pin!(dispatch(Method::POST, MUTATE, body, local()));
            poll_fn(|cx| {
                assert!(read.as_mut().poll(cx).is_pending());
                assert!(mutate.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            tokio::time::timeout(bound, f.runtime.close())
                .await
                .unwrap();
            for refused in [
                tokio::time::timeout(bound, read).await.unwrap().unwrap(),
                tokio::time::timeout(bound, mutate).await.unwrap().unwrap(),
            ] {
                assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
                let (.., RouteBody::Buffered(Some(body))) = refused.into_parts() else {
                    panic!("expected ticket JSON");
                };
                let body: Value = garcon_js::json::from_slice(&body).unwrap();
                assert_eq!(body["errorCode"], "TICKET_STORAGE_UNAVAILABLE");
            }
        })
        .await;
}

#[tokio::test]
async fn keeps_observed_authority_separate_from_declared_chat_provenance() {
    LocalSet::new().run_until(async {
    let f = Fixture::new().await;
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
        .write_or_replay(|| Ok(parse_ticket_mutation_payload(&payload).unwrap()), context, &CancellationToken::new(), || Ok(())).await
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
    }).await;
}

#[tokio::test]
async fn returns_the_original_create_after_restart_and_declared_chat_deletion_while_current_settings_still_gate_it()
 {
    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::new().await;
            let request = f.request(
                1,
                json!({"action":"create","input":synthetic_ticket()}),
                true,
            );
            let created = f.send(&request, ServerPrincipal::Local).await;
            assert_eq!(created.0, StatusCode::CREATED, "{created:?}");
            f.chat_exists.set(false);
            f.reopen().await;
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
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .len(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_an_old_store_identity_even_if_the_replacement_contains_the_same_ticket_and_revision()
 {
    LocalSet::new()
        .run_until(async {
            let mut f = Fixture::new().await;
            let created = f.create(1, synthetic_ticket()).await;
            let request = f.request(
                2,
                json!({"action":"update","ticketId":created["ticket"]["id"],
        "expectedRevision":1,"patch":{"title":"Stale request"}}),
                false,
            );
            f.runtime.close().await;
            std::fs::rename(
                f.root.path().join("tickets.sqlite"),
                f.root.path().join("tickets.saved.sqlite"),
            )
            .unwrap();
            f.reopen().await;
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
            let items = f
                .runtime
                .service()
                .unwrap()
                .reader(&CancellationToken::new(), || Ok(()))
                .await
                .unwrap()
                .list(&json!({}))
                .await
                .unwrap()
                .items;
            assert_eq!(items[0].title, "Synthetic ticket");
        })
        .await;
}

#[tokio::test]
async fn returns_conflict_snapshots_and_typed_policies_without_raw_storage_errors() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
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
            let ticket: Ticket = serde_json::from_value(created["ticket"].clone()).unwrap();
            let comment = TicketComment {
                id: "comment-synthetic".to_owned(),
                ticket_id: ticket.id.clone(),
                sequence: 1,
                revision: 1,
                body: Some("Synthetic comment".to_owned()),
                deleted_at: None,
                author: ticket.created_by.clone(),
                created_at: ticket.created_at.clone(),
                updated_at: ticket.updated_at.clone(),
            };
            let snapshots = ticket_error_response(Box::new(TicketDomainError::new(
                TicketErrorCode::try_from(ErrorCode::TICKET_COMMENT_REVISION_CONFLICT).unwrap(),
                "Synthetic conflict",
                Some(ticket.clone()),
                Some(comment.clone()),
            )))
            .unwrap();
            assert_eq!(snapshots.status(), StatusCode::CONFLICT);
            assert_eq!(snapshots.headers().len(), 2);
            assert_eq!(snapshots.headers()[CONTENT_TYPE], "application/json");
            assert_eq!(snapshots.headers()[CACHE_CONTROL], "no-store");
            assert_eq!(
                str::from_utf8(snapshots.body().as_deref().unwrap()).unwrap(),
                format!(
                    r#"{{"success":false,"error":"Synthetic conflict","errorCode":"TICKET_COMMENT_REVISION_CONFLICT","retryable":false,"currentTicket":{},"currentComment":{}}}"#,
                    garcon_js::json::to_string(&ticket).unwrap(),
                    garcon_js::json::to_string(&comment).unwrap(),
                )
            );
            for (registered, code) in ERROR_CODES.iter().filter_map(|&error| {
                TicketErrorCode::try_from(error)
                    .ok()
                    .map(|code| (error, code))
            }) {
                let policy = ticket_error_policy(code);
                let failure = || ticket_error(registered, "Synthetic domain error");
                let reply = ticket_error_response(failure().into()).unwrap();
                assert_eq!(reply.status().as_u16(), policy.status.as_u16(), "{registered}");
                assert_eq!(reply.headers().len(), 2, "{registered}");
                assert_eq!(
                    str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
                    format!(
                        r#"{{"success":false,"error":"Synthetic domain error","errorCode":"{}","retryable":{}}}"#,
                        registered.as_str(),
                        policy.retryable,
                    ),
                    "{registered}"
                );
                let reply = RouteError::reported(Box::new(failure()))
                    .into_response()
                    .unwrap();
                assert_eq!(reply.status().as_u16(), policy.status.as_u16(), "{registered}");
                let bytes = reply.body().as_ref().expect("error JSON");
                let body: Value = garcon_js::json::from_slice(bytes).unwrap();
                assert_eq!(body["errorCode"], registered.as_str());
                assert_eq!(body["retryable"], policy.retryable);
            }
            let error = std::io::Error::other("PRIVATE DATABASE PATH");
            let reply = ticket_error_response(Box::new(error)).unwrap();
            assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let bytes = reply.body().as_ref().expect("error JSON");
            assert!(!str::from_utf8(bytes).unwrap().contains("PRIVATE"));
        })
        .await;
}

#[test]
fn answers_every_ticket_error_code_with_its_policy_status_and_exact_bytes() {
    let table = [
        (ErrorCode::TICKET_VALIDATION_FAILED, 400, false),
        (ErrorCode::TICKET_UNAUTHORIZED, 401, false),
        (ErrorCode::TICKET_FORBIDDEN, 403, false),
        (ErrorCode::TICKET_COMMANDS_DISABLED, 403, false),
        (ErrorCode::TICKET_NOT_FOUND, 404, false),
        (ErrorCode::TICKET_COMMENT_NOT_FOUND, 404, false),
        (ErrorCode::TICKET_CHAT_NOT_FOUND, 404, false),
        (ErrorCode::TICKET_STORE_CHANGED, 409, false),
        (ErrorCode::TICKET_REVISION_CONFLICT, 409, false),
        (ErrorCode::TICKET_COMMENT_REVISION_CONFLICT, 409, false),
        (ErrorCode::TICKET_ALREADY_CLAIMED, 409, false),
        (ErrorCode::TICKET_REQUEST_CONFLICT, 409, false),
        (ErrorCode::TICKET_RELATIONSHIP_CYCLE, 409, false),
        (ErrorCode::TICKET_INVALID_TRANSITION, 409, false),
        (ErrorCode::TICKET_LIMIT_REACHED, 409, false),
        (ErrorCode::TICKET_SOURCE_UNAVAILABLE, 409, false),
        (ErrorCode::TICKET_COLLECTION_CHANGED, 409, true),
        (ErrorCode::TICKET_REQUEST_TOO_LARGE, 413, false),
        (ErrorCode::TICKET_RESULT_TOO_LARGE, 413, false),
        (ErrorCode::TICKET_PROJECT_UNAVAILABLE, 503, true),
        (ErrorCode::TICKET_STORAGE_UNAVAILABLE, 503, false),
        (ErrorCode::TICKET_INTERNAL_ERROR, 500, false),
    ];
    let mut tabled: Vec<_> = table.iter().map(|&(code, _, _)| code.as_str()).collect();
    tabled.sort_unstable();
    let mut registered: Vec<_> = ERROR_CODES
        .iter()
        .filter(|&&code| TicketErrorCode::try_from(code).is_ok())
        .map(|code| code.as_str())
        .collect();
    registered.sort_unstable();
    assert_eq!(tabled, registered);
    for (code, status, retryable) in table {
        let reply = ticket_error_response(ticket_error(code, "Synthetic refusal").into()).unwrap();
        assert_eq!(reply.status().as_u16(), status, "{code}");
        assert_eq!(reply.headers().len(), 2, "{code}");
        assert_eq!(reply.headers()[CONTENT_TYPE], "application/json", "{code}");
        assert_eq!(reply.headers()[CACHE_CONTROL], "no-store", "{code}");
        assert_eq!(
            str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic refusal","errorCode":"{}","retryable":{retryable}}}"#,
                code.as_str(),
            ),
            "{code}"
        );
    }
}

#[test]
fn answers_a_plain_domain_error_outside_the_error_statuses_as_an_internal_error_with_its_code() {
    for (status, retryable) in [
        (0, false),
        (200, true),
        (399, false),
        (600, true),
        (999, false),
        (u16::MAX, true),
    ] {
        let reply = ticket_error_response(Box::new(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Synthetic out-of-range refusal",
            status,
            retryable,
        )))
        .unwrap();
        assert_eq!(
            reply.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{status}"
        );
        assert_eq!(reply.headers().len(), 2, "{status}");
        assert_eq!(
            str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic out-of-range refusal","errorCode":"VALIDATION_FAILED","retryable":{retryable}}}"#
            ),
            "{status}"
        );
    }
}

#[tokio::test]
async fn packs_a_requested_100_escape_heavy_summaries_into_legal_pages_without_skipped_records() {
    LocalSet::new().run_until(async {
    let f = Fixture::new().await;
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
    }).await;
}

#[tokio::test]
async fn recorded_mutation_refusals_precede_storage_dispatch() {
    use futures::FutureExt;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let service = f.runtime.service().unwrap();
            let signal = CancellationToken::new();
            let mut occupied = Vec::new();
            for _ in 0..32 {
                occupied.push(service.reader(&signal, || Ok(())).await.unwrap());
            }
            for (_, input) in crate::routes::recorded_refusals::inputs(
                "ticket-commands",
                &[("parseHttpTicketMutationRequest", 57)],
            ) {
                let (status, body) = f
                    .send(&input, ServerPrincipal::Local)
                    .now_or_never()
                    .expect("invalid mutation waited for storage");
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(
                    body["errorCode"],
                    ErrorCode::TICKET_VALIDATION_FAILED.as_str()
                );
            }
            drop(occupied);
            f.runtime.close().await;
        })
        .await;
}
