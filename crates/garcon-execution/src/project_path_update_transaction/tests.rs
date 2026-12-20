use std::cell::RefCell;

use async_trait::async_trait;
use garcon_cases::{CaseError, replay, text};
use garcon_chats::store::{NewChatRegistryEntry, PhasedChatUpdate};
use garcon_contract::preambles::ChatPreambleSelection;
use garcon_interface::{
    domain_error::as_domain_error,
    errors::{AgentIntegrationError, is_agent_integration_error_code},
};
use garcon_js::json::Opaque;
use garcon_test_doubles::{LogLevel, RecordingLogger};
use serde_json::{Value, json};

use super::*;

struct Preparation {
    mode: String,
    native: AgentNativeSessionRef,
    effects: Rc<RefCell<Vec<Value>>>,
}

#[async_trait(?Send)]
impl AgentProjectPathUpdatePreparation for Preparation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef> {
        match self.mode.as_str() {
            "prepared" => OptionalNullable::some(&self.native),
            "cleared" => OptionalNullable::NULL,
            _ => OptionalNullable::ABSENT,
        }
    }

    async fn commit(&self) -> ExecutionOperationResult<()> {
        self.effects.borrow_mut().push(json!("commit"));
        if self.mode == "cleanup-failed" {
            return Err("synthetic cleanup failure".into());
        }
        Ok(())
    }

    async fn rollback(&self) -> ExecutionOperationResult<()> {
        self.effects.borrow_mut().push(json!("rollback"));
        if matches!(
            self.mode.as_str(),
            "double-failure" | "missing-rollback-failed"
        ) {
            return Err("synthetic rollback failure".into());
        }
        Ok(())
    }
}

fn native(id: &str) -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: "test".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"id": id})),
    }
}

async fn trace(mode: &str) -> Value {
    let effects = Rc::new(RefCell::new(Vec::new()));
    let logger = RecordingLogger::default();
    let result = run_project_path_update_transaction(
        ProjectPathTransaction {
            chat_id: &ChatId::parse_str("1783725900000200").unwrap(),
            agent_id: "test",
            fallback_native_session: if mode == "fallback-absent" {
                OptionalNullable::ABSENT
            } else {
                OptionalNullable::some(native("fallback"))
            },
            logger: &logger,
        },
        async {
            effects.borrow_mut().push(json!("prepare"));
            if mode == "scope-mismatch" {
                use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
                return Err(AgentCallError::new(
                    AgentDeliveryOutcome::Unknown,
                    "Preparation owner changed",
                )
                .into());
            }
            if mode == "untyped" {
                return Err("synthetic preparation failure".into());
            }
            if let Some(code) = mode.strip_prefix("prepare:") {
                let code = is_agent_integration_error_code(&json!(code)).unwrap();
                return Err(AgentIntegrationError::new(
                    code,
                    "synthetic preparation failure",
                    true,
                    None,
                )
                .into());
            }
            if mode == "no-preparation" {
                return Ok(None);
            }
            let preparation: Rc<dyn AgentProjectPathUpdatePreparation> = Rc::new(Preparation {
                mode: mode.into(),
                native: native("relocated"),
                effects: effects.clone(),
            });
            Ok(Some(preparation))
        },
        async |session| {
            effects.borrow_mut().push(if session.is_absent() {
                json!(["persist", "absent"])
            } else {
                json!(["persist", session])
            });
            match mode {
                "missing" | "missing-rollback-failed" => WriteOutcome::Missing,
                "persist-failed" | "double-failure" => WriteOutcome::Rejected(
                    RegistryError::Invalid("synthetic persistence failure".into()),
                ),
                _ => {
                    let chat = NewChatRegistryEntry::new(
                        ChatId::parse_str("1783725900000200").unwrap(),
                        "test".into(),
                        "model".into(),
                        "updated".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    );
                    WriteOutcome::Installed {
                        update: Box::new(PhasedChatUpdate {
                            entry: ResolvedChat {
                                id: chat.id,
                                entry: chat.entry,
                            },
                            changed: true,
                            durability: RegistryDurability::Durable,
                        }),
                        sync_error: None,
                        observer_error: (mode == "observer-failed")
                            .then(|| RegistryError::Invalid("observer failed".into())),
                    }
                }
            }
        },
        |updated, publish_session| {
            assert_eq!(publish_session, mode != "fallback-absent");
            effects
                .borrow_mut()
                .push(json!(["publish", updated.entry.project_path]));
            if mode == "publish-failed" {
                return Err("synthetic publication failure".into());
            }
            Ok(())
        },
    )
    .await;
    let warnings = logger.messages(LogLevel::Warn).len();
    match result {
        Ok(result) => {
            json!({ "result": result.entry.project_path, "effects": &*effects.borrow(), "warnings": warnings })
        }
        Err(error) => {
            let domain = as_domain_error(error.as_ref());
            let cause = error.source();
            let cause_errors = cause
                .and_then(|cause| cause.downcast_ref::<ProjectPathPersistenceRollbackError>())
                .map_or_else(Vec::new, |error| {
                    vec![
                        error.persistence_error.to_string(),
                        error.rollback_error.to_string(),
                    ]
                });
            json!({
                "error": {
                    "code": domain.map(|error| error.code.as_str()),
                    "message": error.to_string(),
                    "status": domain.map(|error| error.status),
                    "retryable": domain.map(|error| error.retryable),
                    "cause": cause.map(ToString::to_string),
                    "causeErrors": cause_errors,
                },
                "effects": &*effects.borrow(), "warnings": warnings,
            })
        }
    }
}

#[test]
fn project_path_transaction_matches_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/project-path-transaction"
        ),
        |name, arguments| {
            if name != "projectPathTransactionTrace" {
                return Err(CaseError::unhandled(name));
            }
            let mode = text(name, arguments.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            Ok(runtime.block_on(trace(mode)))
        },
    );
}

#[tokio::test]
async fn observer_failure_still_publishes_and_commits() {
    let outcome = trace("observer-failed").await;
    assert_eq!(outcome["error"]["message"], "observer failed");
    assert_eq!(outcome["effects"][2], json!(["publish", "updated"]));
    assert_eq!(outcome["effects"][3], "commit");
}

#[tokio::test]
async fn unknown_preparation_delivery_stops_before_persistence() {
    let outcome = trace("scope-mismatch").await;
    assert_eq!(
        outcome["error"]["code"],
        "PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN"
    );
    assert_eq!(outcome["error"]["status"], 504);
    assert_eq!(outcome["effects"], json!(["prepare"]));
}
