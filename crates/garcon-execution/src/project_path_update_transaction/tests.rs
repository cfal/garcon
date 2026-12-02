use std::cell::{Cell, RefCell};

use async_trait::async_trait;
use garcon_base::domain_error::as_domain_error;
use garcon_cases::{CaseError, replay, text};
use garcon_interface::errors::{AgentIntegrationError, is_agent_integration_error_code};
use garcon_js::json::Opaque;
use serde_json::{Value, json};

use super::*;

#[derive(Default)]
struct Warnings(Cell<u32>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn error(&self, _: &str) {}
    fn warn(&self, _: &str) {
        self.0.set(self.0.get() + 1);
    }
}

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
    let logger = Warnings::default();
    let result = run_project_path_update_transaction(
        ProjectPathTransaction {
            chat_id: "synthetic-chat",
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
                "missing" | "missing-rollback-failed" => Ok(None),
                "persist-failed" | "double-failure" => Err("synthetic persistence failure".into()),
                _ => Ok(Some("updated")),
            }
        },
        |updated| {
            effects.borrow_mut().push(json!(["publish", updated]));
            if mode == "publish-failed" {
                return Err("synthetic publication failure".into());
            }
            Ok(())
        },
    )
    .await;
    let warnings = logger.0.get();
    match result {
        Ok(result) => {
            json!({ "result": result, "effects": &*effects.borrow(), "warnings": warnings })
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
