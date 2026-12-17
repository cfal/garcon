use std::{cell::RefCell, collections::HashMap, io, rc::Rc, sync::Arc};

use futures::{StreamExt, stream};
use garcon_base::{event_loop::EventLoopSteps, json_file_store::sync_directory, private_file};
use garcon_contract::{
    chat_message_coercion::ChatContentMode,
    chat_types::{ChatMessage, CommandResultMessage, parse_chat_message},
    command_output::{CommandCapture, CommandOutcome, CommandOutcomeKind, CommandWorkingDirectory},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentScopedStorage,
    native_history::{AgentHistoryStream, AgentImportedTranscriptRow},
    resources::ExecutorResult,
    transcript::AgentNativeSessionRef,
};
use garcon_js::{Clock, json, path::native, to_iso_string};
use rusqlite::{OptionalExtension, params, types::ValueRef};
use serde::Serialize;
use serde_json::{Value, json as object};
use tokio::{fs, sync::OnceCell};
use tokio_util::sync::CancellationToken;

const SCHEMA: &str = "CREATE TABLE session (version INTEGER NOT NULL, id TEXT NOT NULL, chat_id TEXT NOT NULL); CREATE TABLE records (seq INTEGER PRIMARY KEY, command_id TEXT NOT NULL, message TEXT NOT NULL, execution TEXT);";

mod database;
use database::{Database, Session, SessionGuard};

pub(crate) trait StoreIo: Clone + 'static {
    async fn after_open(&self, _log: &NativeLog) {}
    async fn persist(&self, path: &str) -> ExecutorResult<()> {
        sync_directory(path).await.map_err(Into::into)
    }
}

#[derive(Clone)]
pub(crate) struct NativeIo;
impl StoreIo for NativeIo {}

pub(crate) struct ShellNativeStore<I = NativeIo> {
    io: I,
    agent_id: String,
    storage: Rc<dyn AgentScopedStorage>,
    clock: Rc<dyn Clock>,
    directory: OnceCell<String>,
    sessions: RefCell<HashMap<String, Arc<Session>>>,
}

impl ShellNativeStore {
    pub(crate) fn new(
        agent_id: String,
        storage: Rc<dyn AgentScopedStorage>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self::with_io(agent_id, storage, clock, NativeIo)
    }
}

impl<I: StoreIo> ShellNativeStore<I> {
    pub(crate) fn with_io(
        agent_id: String,
        storage: Rc<dyn AgentScopedStorage>,
        clock: Rc<dyn Clock>,
        io: I,
    ) -> Self {
        Self {
            io,
            agent_id,
            storage,
            clock,
            directory: OnceCell::new(),
            sessions: RefCell::default(),
        }
    }

    pub(crate) async fn directory(&self) -> ExecutorResult<&str> {
        let directory = self
            .directory
            .get_or_try_init(|| async {
                let directory = self.storage.directory("sessions-v1").await?;
                let mut current = directory.clone();
                loop {
                    self.io.persist(&current).await?;
                    let parent = native::dirname(&current);
                    if parent == current {
                        break;
                    }
                    current = parent;
                }
                Ok::<_, Box<dyn std::error::Error>>(directory)
            })
            .await?;
        Ok(directory)
    }

    pub(crate) async fn initialize(&self) -> ExecutorResult<()> {
        let directory = self.directory().await?;
        let mut entries = fs::read_dir(directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            if !entry.file_name().to_string_lossy().starts_with("command-") {
                continue;
            }
            let result = if entry.file_type().await?.is_dir() {
                fs::remove_dir_all(entry.path()).await
            } else {
                fs::remove_file(entry.path()).await
            };
            ignore_missing(result)?;
        }
        sync_directory(directory).await?;
        Ok(())
    }

    pub(crate) fn reference(&self, session_id: &str) -> ExecutorResult<AgentNativeSessionRef> {
        if !valid_id(session_id) {
            return Err("Invalid shell session ID".into());
        }
        Ok(AgentNativeSessionRef {
            owner_id: self.agent_id.clone(),
            schema_version: 1,
            value: object!({ "sessionId": session_id }).into(),
        })
    }

    pub(crate) fn session_id<'a>(
        &self,
        reference: Option<&'a AgentNativeSessionRef>,
        expected: Option<&str>,
    ) -> Result<&'a str, AgentIntegrationError> {
        let reference = reference
            .filter(|reference| {
                reference.owner_id == self.agent_id && reference.schema_version == 1
            })
            .ok_or_else(unavailable)?;
        reference.value["sessionId"]
            .as_str()
            .filter(|id| {
                valid_id(id)
                    && expected
                        .filter(|id| !id.is_empty())
                        .is_none_or(|expected| *id == expected)
            })
            .ok_or_else(unavailable)
    }

    pub(crate) async fn path(&self, session_id: &str) -> ExecutorResult<String> {
        self.reference(session_id)?;
        Ok(native::join(&[
            self.directory().await?,
            &format!("{session_id}.sqlite"),
        ]))
    }

    pub(crate) async fn create(
        &self,
        session_id: &str,
        chat_id: &str,
    ) -> ExecutorResult<NativeLog> {
        let path = self.path(session_id).await?;
        let guard = self.acquire(session_id).await?;
        let mut options = private_file::async_file_options();
        options.create_new(true).write(true);
        drop(options.open(&path).await?);
        let (id, owner) = (session_id.to_owned(), chat_id.to_owned());
        let directory = self.directory().await?;
        let opened = Database::open(path.clone(), guard.clone(), move |db| {
            db.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA synchronous = EXTRA;")?;
            db.execute_batch(SCHEMA)?;
            db.execute("INSERT INTO session VALUES (1, ?, ?)", params![id, owner])?;
            Ok(true)
        })
        .await;
        let result = match opened {
            Ok(db) => match self.io.persist(directory).await {
                Ok(()) => Ok(self.log(db).await),
                Err(error) => {
                    db.close().await?;
                    Err(error)
                }
            },
            Err(error) => Err(error),
        };
        if result.is_err() {
            guard.require_released()?;
            self.remove_files(&path).await?;
        }
        result
    }

    pub(crate) async fn load(&self, session_id: &str, chat_id: &str) -> ExecutorResult<NativeLog> {
        let path = self.path(session_id).await?;
        let guard = self.acquire(session_id).await?;
        if !fs::symlink_metadata(&path).await?.is_file() {
            return Err(unavailable().into());
        }
        let (id, owner) = (session_id.to_owned(), chat_id.to_owned());
        let db = Database::open(path, guard, move |db| {
            db.execute_batch("PRAGMA synchronous = EXTRA;")?;
            let mut query = db.prepare("SELECT * FROM session")?;
            let mut rows = query.query([])?;
            let matching = if let Some(header) = rows.next()? {
                matches!(
                    header.get_ref("version"),
                    Ok(ValueRef::Integer(1) | ValueRef::Real(1.0))
                ) && matches!(header.get_ref("id"), Ok(ValueRef::Text(value)) if value == id.as_bytes())
                    && matches!(header.get_ref("chat_id"), Ok(ValueRef::Text(value)) if value == owner.as_bytes())
            } else {
                false
            };
            if !matching || rows.next()?.is_some() {
                return Ok(false);
            }
            Ok(db.query_row("SELECT 1 FROM records LIMIT 1", [], |_| Ok(()))
                .optional()?.is_some())
        }).await?;
        Ok(self.log(db).await)
    }

    async fn acquire(&self, session_id: &str) -> ExecutorResult<Arc<SessionGuard>> {
        let session = {
            let mut sessions = self.sessions.borrow_mut();
            sessions.retain(|_, session| Arc::strong_count(session) > 1 || session.close_failed());
            sessions.entry(session_id.to_owned()).or_default().clone()
        };
        session.acquire().await
    }

    async fn log(&self, db: Database) -> NativeLog {
        let log = NativeLog {
            db,
            clock: self.clock.clone(),
        };
        self.io.after_open(&log).await;
        log
    }

    pub(crate) async fn remove(&self, session_id: &str) -> ExecutorResult<()> {
        let path = self.path(session_id).await?;
        let _guard = self.acquire(session_id).await?;
        self.remove_files(&path).await
    }

    async fn remove_files(&self, path: &str) -> ExecutorResult<()> {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            ignore_missing(fs::remove_file(format!("{path}{suffix}")).await)?;
        }
        self.io.persist(self.directory().await?).await?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::{cell::RefCell, future::ready, rc::Rc};

    use futures::future::LocalBoxFuture;

    use super::{ExecutorResult, NativeIo, NativeLog, StoreIo};

    pub(crate) type AfterOpen = Rc<dyn Fn(&NativeLog) -> LocalBoxFuture<'_, ()>>;
    pub(crate) type DirectorySync = Rc<dyn Fn(&str) -> Result<(), String>>;

    pub(crate) fn on_open(action: impl Fn(&NativeLog) + 'static) -> AfterOpen {
        on_open_async(move |log| {
            action(log);
            Box::pin(ready(()))
        })
    }

    pub(crate) fn on_open_async(
        hook: impl for<'a> Fn(&'a NativeLog) -> LocalBoxFuture<'a, ()> + 'static,
    ) -> AfterOpen {
        Rc::new(hook)
    }

    #[derive(Default, Clone)]
    pub(crate) struct ObservedIo {
        opened: Rc<RefCell<Option<AfterOpen>>>,
        sync: Rc<RefCell<Option<DirectorySync>>>,
    }

    impl ObservedIo {
        pub(crate) fn observe(
            &self,
            opened: Option<AfterOpen>,
            sync: Option<DirectorySync>,
        ) -> garcon_base::subscription::Subscription {
            let previous_open = self.opened.replace(opened);
            let previous_sync = self.sync.replace(sync);
            let io = self.clone();
            garcon_base::subscription::Subscription::new(move || {
                io.opened.replace(previous_open);
                io.sync.replace(previous_sync);
            })
        }
    }

    impl StoreIo for ObservedIo {
        async fn after_open(&self, log: &NativeLog) {
            let opened = self.opened.borrow().clone();
            if let Some(opened) = opened {
                opened(log).await;
            }
        }

        async fn persist(&self, path: &str) -> ExecutorResult<()> {
            if let Some(sync) = self.sync.borrow().clone() {
                return sync(path).map_err(Into::into);
            }
            NativeIo.persist(path).await
        }
    }
}

#[cfg(test)]
mod tests;

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, &byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

pub(crate) struct NativeLog {
    db: Database,
    clock: Rc<dyn Clock>,
}

impl NativeLog {
    pub(crate) async fn append(
        &self,
        command_id: &str,
        message: &ChatMessage,
        execution: Option<&Value>,
    ) -> ExecutorResult<()> {
        let message = serde_json::to_string(message)?;
        let execution = execution.map(json::stringify);
        self.insert_record(command_id, message, execution).await
    }

    pub(crate) async fn append_process_result(
        &self,
        message: &CommandResultMessage,
    ) -> ExecutorResult<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ProcessOutcome<'a> {
            outcome: CommandOutcomeKind,
            exit_code: Option<u64>,
            signal: Option<&'a str>,
            cwd: &'a CommandWorkingDirectory,
            capture: CommandCapture,
        }

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ProcessResult<'a> {
            timestamp: &'a str,
            command_id: &'a str,
            result: ProcessOutcome<'a>,
            #[serde(rename = "type")]
            kind: &'static str,
            content: &'a str,
        }

        let result = &message.result;
        let stored = serde_json::to_string(&ProcessResult {
            timestamp: &message.timestamp,
            command_id: &message.command_id,
            result: ProcessOutcome {
                outcome: result.outcome,
                exit_code: result.exit_code,
                signal: result.signal.as_deref(),
                cwd: &result.cwd,
                capture: result.capture,
            },
            kind: CommandResultMessage::TYPE,
            content: &message.content,
        })?;
        self.insert_record(&message.command_id, stored, None).await
    }

    async fn insert_record(
        &self,
        command_id: &str,
        message: String,
        execution: Option<String>,
    ) -> ExecutorResult<()> {
        let command_id = command_id.to_owned();
        self.db
            .query(move |db| {
                db.execute(
                    "INSERT INTO records (command_id, message, execution) VALUES (?, ?, ?)",
                    params![command_id, message, execution],
                )
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn reconcile(&self) -> ExecutorResult<()> {
        let tail = self
            .db
            .query(|db| {
                db.query_row(
                    "SELECT command_id, message, execution FROM records ORDER BY seq DESC LIMIT 1",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
            })
            .await?;
        let Some((command_id, message, execution)) = tail else {
            return Ok(());
        };
        let message = parse_message(&message)?;
        if !matches!(message, ChatMessage::CommandResult(_))
            && !completed_note(&message, execution.as_deref())?
        {
            let message = CommandResultMessage::new(
                to_iso_string(self.clock.now_ms())?,
                command_id.clone(),
                CommandOutcome {
                    outcome: CommandOutcomeKind::Unknown,
                    exit_code: None,
                    signal: None,
                    capture: CommandCapture::Incomplete,
                    cwd: CommandWorkingDirectory::Unavailable {
                        reason: "The executor found a command without a recorded outcome."
                            .to_owned(),
                    },
                },
            );
            self.append(&command_id, &ChatMessage::CommandResult(message), None)
                .await?;
        }
        Ok(())
    }

    async fn read_batch(&self, seq: i64) -> ExecutorResult<Vec<(i64, String)>> {
        self.db
            .query(move |db| {
                let mut query = db.prepare(
                    "SELECT seq, message FROM records WHERE seq > ? ORDER BY seq LIMIT 64",
                )?;
                let rows = query.query_map([seq], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect()
            })
            .await
    }

    pub(crate) async fn close(self) -> ExecutorResult<()> {
        self.db.close().await
    }

    pub(crate) fn messages(self, signal: CancellationToken) -> AgentHistoryStream<'static> {
        stream::try_unfold(
            (self, signal, 0, None),
            |(log, signal, seq, steps)| async move {
                let mut steps = steps.unwrap_or_else(|| EventLoopSteps::new("shell-native-import"));
                let result = async {
                    crate::check_signal(Some(&signal))?;
                    let batch = log.read_batch(seq).await?;
                    crate::check_signal(Some(&signal))?;
                    if batch.is_empty() {
                        return Ok(None);
                    }
                    let mut seq = seq;
                    let mut rows = Vec::with_capacity(batch.len());
                    for (ordinal, raw) in batch {
                        let message = parse_message(&raw)?;
                        match &message {
                            ChatMessage::User(user)
                                if user.metadata.as_ref().is_some_and(|metadata| {
                                    metadata.content_mode == Some(ChatContentMode::Literal)
                                }) => {}
                            ChatMessage::CommandOutput(_) | ChatMessage::CommandResult(_) => {}
                            _ => return Err(unavailable().into()),
                        }
                        rows.push(AgentImportedTranscriptRow {
                            message,
                            provider_meta: None,
                        });
                        seq = ordinal;
                        steps.next().await;
                    }
                    Ok(Some((rows, seq)))
                }
                .await;
                match result {
                    Ok(Some((rows, seq))) => Ok(Some((rows, (log, signal, seq, Some(steps))))),
                    Ok(None) => {
                        log.close().await?;
                        Ok(None)
                    }
                    Err(error) => {
                        let _ = log.close().await;
                        Err(error)
                    }
                }
            },
        )
        .boxed_local()
    }
}

fn parse_message(text: &str) -> ExecutorResult<ChatMessage> {
    parse_chat_message(&json::parse(text)?)?.ok_or_else(|| unavailable().into())
}

fn completed_note(message: &ChatMessage, execution: Option<&str>) -> ExecutorResult<bool> {
    let Some(execution) = execution.filter(|text| !text.is_empty()) else {
        return Ok(false);
    };
    let record = json::parse(execution)?;
    let format = record["format"].as_str();
    Ok(record["kind"] == "note"
        && json::as_number(&record["version"]) == Some(1.0)
        && record["completed"] == true
        && matches!(format, Some("plain" | "markdown"))
        && matches!(message, ChatMessage::User(user) if user.metadata.as_ref().is_some_and(|metadata|
            metadata.content_mode == Some(ChatContentMode::Literal)
                && metadata.content_format.map(garcon_contract::input_format::InputFormat::as_str) == format
        )))
}

fn unavailable() -> AgentIntegrationError {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
        "The selected shell history is missing or invalid.",
        false,
        None,
    )
}
