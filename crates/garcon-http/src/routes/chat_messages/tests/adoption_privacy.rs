use std::cell::RefCell;

use futures::{StreamExt, future::LocalBoxFuture, stream};
use garcon_base::{
    domain_error::TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE,
    errors::NamedError,
    log::{LogLevel, LogMethod, ScopedLogger, Sink},
};
use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_types::ChatMessage};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentLogger,
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream},
    resources::AgentInstanceCallOptions,
    versioned_settings::VersionedSettings,
};
use garcon_js::json::Opaque;
use garcon_ledger::{
    adoption::{
        CarryoverQuarantine, LegacyHistoryIntegration, RegisteredTranscriptChat,
        TranscriptAdoptionIntegrations, TranscriptAdoptionOptions, TranscriptAdoptionRegistry,
        TranscriptAdoptionService, TranscriptFrozenHistory, TranscriptSessionCache,
    },
    sqlite_operations::LedgerResult,
    store::{TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use indexmap::IndexMap;
use serde_json::{Value, json};

use super::{
    http_boundary::{CHAT, Fixture},
    *,
};

const AGENT: &str = "test-provider";
const SENTINEL: &str = "PRIVATE_TRANSCRIPT_SENTINEL_9e806c88";

struct SourcePorts;

impl TranscriptAdoptionRegistry<()> for SourcePorts {
    fn get_chat(&self, chat: &str) -> Option<RegisteredTranscriptChat<()>> {
        assert_eq!(chat, CHAT);
        Some(RegisteredTranscriptChat {
            agent_id: AGENT.into(),
            executor_id: None,
            ownership_epoch: "owner-1".into(),
            project_path: "/synthetic/project".into(),
            model: "model".into(),
            settings_by_agent: Default::default(),
            session: TranscriptSessionCache {
                agent_session_id: Some("session-1".into()),
                ..Default::default()
            },
            carryover: (),
            quarantine: None,
        })
    }
    fn update_session_cache(&self, _: &str, _: TranscriptSessionCache) -> LedgerResult<()> {
        panic!("failed adoption must not publish a session");
    }
}

impl TranscriptAdoptionIntegrations for SourcePorts {
    fn require(&self, id: &str, executor: Option<&str>) -> LedgerResult<LegacyHistoryIntegration> {
        assert_eq!(id, AGENT);
        assert_eq!(executor, None);
        Ok(LegacyHistoryIntegration {
            agent_id: id.into(),
            settings: Rc::new(VersionedSettings::new(
                AgentSettingsEnvelope {
                    owner_id: id.into(),
                    schema_version: 1,
                    values: json!({}).into(),
                },
                vec![],
                None,
            )),
            importer: Some(Rc::new(Self)),
        })
    }
}

impl TranscriptFrozenHistory<()> for SourcePorts {
    fn revision(&self, _: &(), _: Option<&CarryoverQuarantine>) -> String {
        "carryover-1".into()
    }
    fn load_all<'a>(
        &'a self,
        _: &'a (),
        _: CancellationToken,
    ) -> LocalBoxFuture<'a, LedgerResult<Vec<ChatMessage>>> {
        Box::pin(async { Ok(vec![]) })
    }
}

impl AgentHistoryImport for SourcePorts {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        assert_eq!(request.chat.chat_id, CHAT);
        assert_eq!(request.chat.agent_session_id.as_deref(), Some("session-1"));
        stream::iter([Err(NamedError {
            name: "SyntaxError".into(),
            code: Some("LEGACY_JSON_PARSE_FAILED".into()),
            message: format!("Invalid provider row containing {SENTINEL}"),
        }
        .into())])
        .boxed_local()
    }
}

#[derive(Default)]
struct Warnings(RefCell<Vec<(String, Value)>>);

impl AgentLogger for Warnings {
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0
            .borrow_mut()
            .push((message.into(), serde_json::to_value(fields).unwrap()));
    }
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {
        unreachable!()
    }
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {
        unreachable!()
    }
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {
        unreachable!()
    }
}

#[derive(Clone, Default)]
struct Logs(Rc<RefCell<Vec<(LogMethod, String)>>>);

impl Sink for Logs {
    fn write(&self, method: LogMethod, line: &str) {
        self.0.borrow_mut().push((method, line.into()));
    }
}

#[tokio::test]
async fn keeps_adoption_source_failures_content_free_through_route_logging_and_response() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default()).unwrap(),
    );
    let warnings = Rc::new(Warnings::default());
    let ports = Rc::new(SourcePorts);
    let adoption = TranscriptAdoptionService::new(TranscriptAdoptionOptions {
        store: store.clone(),
        registry: ports.clone(),
        integrations: ports.clone(),
        frozen_history: ports,
        on_adopted: None,
        logger: Some(warnings.clone()),
        clock: None,
    });
    let key = store.register_chat_key(CHAT).unwrap();
    let adopted_key = key.clone();
    let logs = Logs::default();
    let route_logger = Rc::new(ScopedLogger::with_sink(
        "routes:chats",
        LogLevel::Debug,
        logs.clone(),
    ));
    let fixture = Fixture::with_logger(
        false,
        async move |_, signal| {
            let error = TranscriptViewAdoption::ensure(
                &adoption,
                &adopted_key,
                Some(TranscriptReadSignal::new(signal)),
            )
            .await
            .unwrap_err();
            let failure = error
                .downcast_ref::<AgentIntegrationError>()
                .expect("typed adoption failure");
            assert_eq!(
                failure.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert_eq!(failure.message, "Transcript adoption source failed");
            assert!(failure.retryable);
            assert_eq!(
                serde_json::to_value(&failure.details).unwrap(),
                json!({"provider":AGENT,"phase":"legacy-history-import"}),
            );
            assert!(std::error::Error::source(failure).is_none());
            Err(error)
        },
        route_logger,
    )
    .await;
    let (status, body) = fixture.get("").await;
    assert_eq!(status, 503);
    assert_eq!(
        body,
        json!({"success":false,"error":TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE,
            "errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":true}),
    );
    assert_eq!(
        *warnings.0.borrow(),
        [(
            "Transcript adoption source failed.".into(),
            json!({"chatId":CHAT,"provider":AGENT,"phase":"legacy-history-import","reason":"LEGACY_JSON_PARSE_FAILED"})
        )]
    );
    assert_eq!(
        *logs.0.borrow(),
        [(
            LogMethod::Error,
            format!(
                "[routes:chats] sessions: error reading messages for {CHAT}: class=AgentIntegrationError code=TRANSCRIPT_UNAVAILABLE"
            )
        )]
    );
    assert!(store.probe_existing_pinned(&key).await.unwrap().is_none());
    store.close_for_test().await.unwrap();
})
        .await;
}
