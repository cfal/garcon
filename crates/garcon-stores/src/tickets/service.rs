use std::{cell::OnceCell, error::Error, path::Path, rc::Rc};

use garcon_base::errors::abort_error;
use garcon_base::ticket_error::validate_ticket_input;
use garcon_contract::{
    error_codes::ErrorCode,
    garcon_ticket_result::{TicketResultData, garcon_ticket_result_content},
    script::ScriptCallResult,
    ticket_commands::{HttpTicketMutationRequest, TicketMutationPayload, TicketReadPayload},
    ticket_query::{
        parse_ticket_comments_query, parse_ticket_history_query, parse_ticket_list_query,
        parse_ticket_read_query,
    },
    ticket_validation::{ticket_integer, ticket_record, ticket_string},
    tickets::{
        TicketActivity, TicketActor, TicketBootstrap, TicketCollectionVersion, TicketCommentView,
        TicketCounts, TicketDetail, TicketFacets, TicketOwner, TicketPage, TicketSequencePage,
        TicketWriteResult,
    },
};
use garcon_js::{Clock, clock::to_iso_string};
use rusqlite::params;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    contracts::{
        TicketAuthority, TicketCaller, TicketMutationContext, ticket_authority_key,
        ticket_fingerprint, validate_ticket_caller,
    },
    errors::{Result, TicketFault, next_ticket_counter, ticket_error},
    mutations::mutate_ticket,
    queries::{
        Facet, TicketReadBudget, count_tickets, list_tickets, read_ticket_comments,
        read_ticket_detail, read_ticket_history, ticket_facets,
    },
    records::{collection_revision, initial_comment_value, read_operation},
    store::TicketStore,
    worker::{TicketDb, TicketPermit},
};

type ChatExists = Rc<dyn Fn(&str) -> bool>;
type CallerResult<T> = std::result::Result<T, Box<dyn Error>>;
pub(super) type TicketInvalidation = Rc<dyn Fn(u64) -> Result<()>>;

pub struct TicketServiceOptions {
    pub chat_exists: ChatExists,
    pub commands_enabled: Rc<dyn Fn() -> bool>,
    pub on_invalidated: Option<TicketInvalidation>,
    pub clock: Rc<dyn Clock>,
}

fn write(
    store: &TicketStore,
    payload: TicketMutationPayload,
    context: TicketMutationContext,
    references: std::result::Result<(), TicketFault>,
    now_ms: i64,
) -> Result<(TicketWriteResult, bool)> {
    store.transaction(|database| {
        if let Some(previous) = read_operation(database, &context)? {
            return Ok((previous, false));
        }
        references.map_err(TicketFault::into_error)?;
        let initial_comment = matches!(
            payload,
            TicketMutationPayload::Comment { .. } | TicketMutationPayload::Close { .. }
        );
        let now = to_iso_string(now_ms)?;
        let commit = mutate_ticket(database, payload, &context, &now)?;
        let mut revision = collection_revision(database)?;
        if commit.changed {
            revision = next_ticket_counter(revision as f64)?;
            database
                .prepare_cached("UPDATE ticket_meta SET revision=? WHERE singleton=1")?
                .execute([revision as i64])?;
        }
        let result = TicketWriteResult {
            success: true,
            version: TicketCollectionVersion {
                store_id: store.store_id().into(),
                collection_revision: revision,
            },
            ticket: commit.ticket,
            comment: commit.comment,
            related_ticket: commit.related_ticket,
        };
        let mut stored = serde_json::to_value(&result)?;
        if initial_comment && let Some(comment) = &result.comment {
            stored["comment"] = initial_comment_value(comment)?;
        }
        database
            .prepare_cached("INSERT INTO ticket_operations VALUES (?,?,?)")?
            .execute(params![
                context.operation_key,
                context.fingerprint,
                serde_json::to_string(&stored)?
            ])?;
        Ok((result, commit.changed))
    })
}

pub struct TicketService {
    db: TicketDb,
    options: TicketServiceOptions,
}

pub(super) struct PreparedTicketService {
    db: TicketDb,
    invalidation: Rc<OnceCell<TicketInvalidation>>,
}

impl PreparedTicketService {
    pub(super) async fn open(path: &Path) -> Result<Self> {
        let invalidation = Rc::new(OnceCell::new());
        let db = TicketDb::open(path, invalidation.clone()).await?;
        Ok(Self { db, invalidation })
    }

    pub(super) fn bind(self, mut options: TicketServiceOptions) -> TicketService {
        if let Some(listener) = options.on_invalidated.take() {
            let _ = self.invalidation.set(listener);
        }
        TicketService {
            db: self.db,
            options,
        }
    }
}

pub struct TicketReader(TicketPermit);

impl TicketService {
    pub async fn open(path: &Path, options: TicketServiceOptions) -> Result<Self> {
        Ok(PreparedTicketService::open(path).await?.bind(options))
    }

    pub fn store_id(&self) -> &str {
        self.db.store_id()
    }

    pub async fn reader(
        &self,
        signal: &CancellationToken,
        check: impl FnOnce() -> CallerResult<()>,
    ) -> Result<TicketReader> {
        let permit = self.db.reserve(signal).await?;
        check()?;
        Ok(TicketReader(permit))
    }

    pub async fn lookup_operation(
        &self,
        context: &TicketMutationContext,
        signal: &CancellationToken,
        check: impl FnOnce() -> CallerResult<()>,
    ) -> Result<Option<TicketWriteResult>> {
        let permit = self.db.reserve(signal).await?;
        check()?;
        self.admit(context)?;
        let context = context.clone();
        permit
            .read(move |store| store.read(|database| read_operation(database, &context)))
            .await
    }

    pub async fn execute_http<Guard: Send + 'static>(
        &self,
        request: HttpTicketMutationRequest,
        caller: TicketCaller,
        signal: &CancellationToken,
        check: impl FnOnce() -> CallerResult<Guard>,
    ) -> Result<TicketWriteResult> {
        let declared = match &caller.actor {
            TicketActor::Chat { .. } => None,
            TicketActor::User {
                declared_chat_id, ..
            }
            | TicketActor::Executor {
                declared_chat_id, ..
            } => Some(declared_chat_id),
        };
        if declared != Some(&request.from_chat_id) {
            return Err(ticket_error(
                ErrorCode::TICKET_UNAUTHORIZED,
                "Ticket caller does not match the authenticated request.",
            )
            .into());
        }
        let context = TicketMutationContext {
            expected_store_id: request.expected_store_id,
            source: None,
            operation_key: json!([
                "http",
                ticket_authority_key(&caller.authority),
                request.request_id
            ])
            .to_string(),
            fingerprint: ticket_fingerprint(&request.payload, &caller)?,
            caller,
        };
        if signal.is_cancelled() {
            return Err(abort_error().into());
        }
        self.execute_checked(|| Ok(request.payload), context, signal, check)
            .await
    }

    pub async fn write_or_replay(
        &self,
        prepare: impl FnOnce() -> CallerResult<TicketMutationPayload>,
        context: TicketMutationContext,
        signal: &CancellationToken,
        check: impl FnOnce() -> CallerResult<()>,
    ) -> Result<TicketWriteResult> {
        self.execute_checked(prepare, context, signal, check).await
    }

    async fn execute_checked<Guard: Send + 'static>(
        &self,
        prepare: impl FnOnce() -> CallerResult<TicketMutationPayload>,
        mut context: TicketMutationContext,
        signal: &CancellationToken,
        check: impl FnOnce() -> CallerResult<Guard>,
    ) -> Result<TicketWriteResult> {
        context.caller = validate_ticket_caller(context.caller)?;
        self.admit(&context)?;
        let permit = self.db.reserve(signal).await?;
        let guard = check()?;
        self.admit(&context)?;
        let payload = match prepare() {
            Ok(payload) => payload,
            Err(error) => {
                return permit
                    .read(move |store| store.read(|database| read_operation(database, &context)))
                    .await?
                    .ok_or_else(|| error.into());
            }
        };
        let references = self
            .require_references(&payload, &context)
            .map_err(TicketFault::capture);
        let now_ms = self.options.clock.now_ms();
        permit
            .run(guard, move |store| {
                match write(store, payload, context, references, now_ms) {
                    Ok((result, changed)) => {
                        let revision = changed.then_some(result.version.collection_revision);
                        (Ok(result), revision)
                    }
                    Err(error) => (Err(error), None),
                }
            })
            .await
    }

    pub async fn close(&self) {
        self.db.close().await;
    }

    pub(super) fn close_blocking(&self) {
        self.db.close_blocking();
    }

    #[cfg(feature = "test-support")]
    pub(super) fn seal_observer_for_test(&self) -> impl Future<Output = ()> + Send + 'static {
        self.db.seal_observer_for_test()
    }
}

impl TicketReader {
    pub async fn bootstrap(self, authority: &TicketAuthority) -> Result<TicketBootstrap> {
        let viewer_key = ticket_authority_key(authority);
        self.0
            .read(move |store| {
                store.read(|database| {
                    Ok(TicketBootstrap {
                        version: TicketCollectionVersion {
                            store_id: store.store_id().into(),
                            collection_revision: collection_revision(database)?,
                        },
                        viewer_key,
                    })
                })
            })
            .await
    }

    pub async fn list(self, value: &Value) -> Result<TicketPage> {
        let query = validate_ticket_input(|| parse_ticket_list_query(value))?;
        self.0
            .read(move |store| {
                store.read(|database| {
                    list_tickets(database, store.store_id(), &query, TicketReadBudget::Http)
                })
            })
            .await
    }

    pub async fn counts(self, value: &Value) -> Result<TicketCounts> {
        let query = validate_ticket_input(|| {
            ticket_record(
                value,
                &[
                    "project",
                    "status",
                    "includeClosed",
                    "priority",
                    "label",
                    "assignee",
                    "ready",
                    "query",
                    "expectedCollectionRevision",
                ],
            )?;
            parse_ticket_list_query(value)
        })?;
        self.0
            .read(move |store| {
                store.read(|database| count_tickets(database, store.store_id(), &query))
            })
            .await
    }

    pub async fn read(self, value: &Value, authority: &TicketAuthority) -> Result<TicketDetail> {
        let query = validate_ticket_input(|| parse_ticket_read_query(value))?;
        let authority = authority.clone();
        self.0
            .read(move |store| {
                store.read(|database| {
                    read_ticket_detail(
                        database,
                        store.store_id(),
                        &query,
                        &authority,
                        TicketReadBudget::Http,
                    )
                })
            })
            .await
    }

    pub async fn comments(
        self,
        value: &Value,
        authority: &TicketAuthority,
    ) -> Result<TicketSequencePage<TicketCommentView>> {
        let query = validate_ticket_input(|| parse_ticket_comments_query(value))?;
        let authority = authority.clone();
        self.0
            .read(move |store| {
                store.read(|database| {
                    read_ticket_comments(
                        database,
                        store.store_id(),
                        &query,
                        &authority,
                        TicketReadBudget::Http,
                    )
                })
            })
            .await
    }

    pub async fn history(self, value: &Value) -> Result<TicketSequencePage<TicketActivity>> {
        let query = validate_ticket_input(|| parse_ticket_history_query(value))?;
        self.0
            .read(move |store| {
                store.read(|database| {
                    read_ticket_history(database, store.store_id(), &query, TicketReadBudget::Http)
                })
            })
            .await
    }

    pub async fn read_command(
        self,
        payload: TicketReadPayload,
        authority: TicketAuthority,
        identity: Value,
    ) -> Result<TicketResultData> {
        self.0
            .read(move |store| {
                let measure = |data| {
                    let mut result = identity.clone();
                    result["status"] = json!("ok");
                    result["data"] = data;
                    garcon_ticket_result_content(&result).len()
                };
                let budget = TicketReadBudget::Markup(&measure);
                store.read(|database| match &payload {
                    TicketReadPayload::List { query } => {
                        list_tickets(database, store.store_id(), query, budget)
                            .map(TicketResultData::List)
                    }
                    TicketReadPayload::Read { query } => {
                        read_ticket_detail(database, store.store_id(), query, &authority, budget)
                            .map(|detail| TicketResultData::Read(Box::new(detail)))
                    }
                    TicketReadPayload::History { query } => {
                        read_ticket_history(database, store.store_id(), query, budget)
                            .map(TicketResultData::History)
                    }
                })
            })
            .await
    }

    pub async fn read_script(
        self,
        payload: TicketReadPayload,
        authority: TicketAuthority,
    ) -> Result<ScriptCallResult> {
        let revalidate = || -> Result<_> {
            let payload = match payload {
                TicketReadPayload::List { query } => TicketReadPayload::List {
                    query: parse_ticket_list_query(&serde_json::to_value(query)?)?,
                },
                TicketReadPayload::Read { query } => TicketReadPayload::Read {
                    query: parse_ticket_read_query(&serde_json::to_value(query)?)?,
                },
                TicketReadPayload::History { query } => TicketReadPayload::History {
                    query: parse_ticket_history_query(&serde_json::to_value(query)?)?,
                },
            };
            Ok(payload)
        };
        let payload = validate_ticket_input(revalidate)?;
        self.0
            .read(move |store| {
                let budget = TicketReadBudget::Script;
                store.read(|database| match &payload {
                    TicketReadPayload::List { query } => {
                        list_tickets(database, store.store_id(), query, budget)
                            .map(ScriptCallResult::TicketList)
                    }
                    TicketReadPayload::Read { query } => {
                        read_ticket_detail(database, store.store_id(), query, &authority, budget)
                            .map(|detail| ScriptCallResult::TicketRead(Box::new(detail)))
                    }
                    TicketReadPayload::History { query } => {
                        read_ticket_history(database, store.store_id(), query, budget)
                            .map(ScriptCallResult::TicketHistory)
                    }
                })
            })
            .await
    }

    pub async fn facets(self, field: Facet, prefix: &str) -> Result<TicketFacets> {
        validate_ticket_input(|| {
            ticket_string(&Value::String(prefix.into()), "prefix")?;
            ticket_integer(
                &json!(prefix.chars().count()),
                "prefix length",
                Some(0.0),
                Some(4096.0),
            )?;
            Ok::<_, garcon_contract::ticket_validation::TicketValidationError>(())
        })?;
        let prefix = prefix.to_owned();
        self.0
            .read(move |store| {
                store.read(|database| ticket_facets(database, store.store_id(), field, &prefix))
            })
            .await
    }
}

impl TicketService {
    fn admit(&self, context: &TicketMutationContext) -> Result<()> {
        if context.expected_store_id != self.store_id() {
            return Err(ticket_error(
                ErrorCode::TICKET_STORE_CHANGED,
                "Ticket storage changed. Preserve the draft and refresh before creating a new request.",
            ).into());
        }
        let from_chat = match &context.caller.actor {
            TicketActor::Chat { .. } => true,
            TicketActor::Executor {
                declared_chat_id, ..
            }
            | TicketActor::User {
                declared_chat_id, ..
            } => declared_chat_id.is_some(),
        };
        if from_chat && !(self.options.commands_enabled)() {
            return Err(ticket_error(
                ErrorCode::TICKET_COMMANDS_DISABLED,
                "Agent ticket commands are disabled.",
            )
            .into());
        }
        Ok(())
    }

    fn require_references(
        &self,
        payload: &TicketMutationPayload,
        context: &TicketMutationContext,
    ) -> Result<()> {
        let caller = &context.caller;
        let chat_id = match &caller.actor {
            TicketActor::Chat { chat_id, .. } => Some(chat_id),
            TicketActor::Executor {
                declared_chat_id, ..
            }
            | TicketActor::User {
                declared_chat_id, ..
            } => declared_chat_id.as_ref(),
        };
        if let Some(id) = chat_id {
            self.require_chat(id)?;
        }
        let owner = match payload {
            TicketMutationPayload::Claim(_) | TicketMutationPayload::Release(_) => {
                Some(&caller.owner)
            }
            TicketMutationPayload::Create { input } => input.assignee.as_ref(),
            TicketMutationPayload::Update(update) => update.patch.assignee.as_option(),
            _ => None,
        };
        if let Some(owner) = owner {
            self.require_owner(owner, caller)?;
        }
        Ok(())
    }

    fn require_owner(&self, owner: &TicketOwner, caller: &TicketCaller) -> Result<()> {
        match owner {
            TicketOwner::Chat { chat_id } => self.require_chat(chat_id),
            TicketOwner::Executor { executor_id } => {
                if !matches!(&caller.actor, TicketActor::Executor { executor_id: id, .. } if id == executor_id)
                {
                    return Err(ticket_error(
                        ErrorCode::TICKET_VALIDATION_FAILED,
                        "An executor assignment must name the authenticated executor.",
                    )
                    .into());
                }
                Ok(())
            }
            TicketOwner::User { owner_key } => {
                if !matches!((&caller.actor, &caller.authority), (TicketActor::User { .. }, TicketAuthority::Principal { key, .. }) if key == owner_key)
                {
                    return Err(ticket_error(
                        ErrorCode::TICKET_VALIDATION_FAILED,
                        "A user assignment must name the current authenticated user.",
                    )
                    .into());
                }
                Ok(())
            }
        }
    }

    fn require_chat(&self, id: &str) -> Result<()> {
        if !(self.options.chat_exists)(id) {
            return Err(ticket_error(
                ErrorCode::TICKET_CHAT_NOT_FOUND,
                "The assigned or declared chat no longer exists.",
            )
            .into());
        }
        Ok(())
    }
}
