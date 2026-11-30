use std::{
    cell::{Cell, RefCell},
    path::Path,
    time::Duration,
};

use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::settings::{AgentCommandsFeatureSettings, DEFAULT_REMOTE_FEATURE_SETTINGS};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsScript {
    enabled: bool,
    steps: Vec<Step>,
    fail: Option<Failure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "operation")]
enum Step {
    Enable {
        enabled: bool,
        #[serde(default)]
        patch: bool,
    },
    ToggleTogether,
    Rebuild,
}

#[derive(Deserialize)]
struct Failure {
    stage: String,
    message: String,
}

struct Harness {
    enabled: Cell<bool>,
    events: RefCell<Vec<Value>>,
    failure: RefCell<Option<Failure>>,
    defer: bool,
}

impl Harness {
    async fn record(&self, stage: &str, event: Value) -> ExecutorResult<()> {
        self.events.borrow_mut().push(event);
        if self.defer {
            tokio::task::yield_now().await;
        }
        if let Some(failure) = self
            .failure
            .borrow_mut()
            .take_if(|failure| failure.stage == stage)
        {
            return Err(failure.message.into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl TranscriptSearchFeatureStore for Harness {
    async fn confirm_durability(&self) -> ExecutorResult<()> {
        self.record("confirm", json!("confirm")).await
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    async fn set_features(&self, patch: SettingsFeaturePatch) -> ExecutorResult<()> {
        let enabled = patch.transcript_search.unwrap().enabled;
        self.record(
            "persist",
            json!({
                "persist": enabled,
                "agentCommands": patch.agent_commands.map(|commands| commands.enabled),
            }),
        )
        .await?;
        self.enabled.set(enabled);
        Ok(())
    }
}

#[async_trait(?Send)]
impl TranscriptSearchLifecycle for Harness {
    async fn start(&self) -> ExecutorResult<()> {
        self.record("start", json!("start")).await
    }

    async fn disable_and_delete(&self) -> ExecutorResult<()> {
        self.record("delete", json!("delete")).await
    }
}

async fn run_script(script: SettingsScript) -> Value {
    let state = Rc::new(Harness {
        enabled: Cell::new(script.enabled),
        events: RefCell::default(),
        failure: RefCell::new(script.fail),
        defer: true,
    });
    let coordinator = TranscriptSearchSettingsCoordinator::new(state.clone(), state.clone());
    let mut results = Vec::new();
    for step in script.steps {
        let result = match step {
            Step::Enable { enabled, patch } => {
                coordinator
                    .set_enabled(
                        enabled,
                        SettingsFeaturePatch {
                            agent_commands: patch.then_some(AgentCommandsFeatureSettings {
                                enabled: false,
                                chat_id_discovery: false,
                                ..DEFAULT_REMOTE_FEATURE_SETTINGS.agent_commands
                            }),
                            ..Default::default()
                        },
                    )
                    .await
            }
            Step::Rebuild => coordinator.rebuild().await,
            Step::ToggleTogether => {
                let (enable, disable) = tokio::join!(
                    coordinator.set_enabled(true, Default::default()),
                    coordinator.set_enabled(false, Default::default()),
                );
                enable.and(disable)
            }
        };
        results.push(match result {
            Ok(()) => Value::Null,
            Err(error) => json!({
                "code": error.downcast_ref::<TranscriptSearchSettingsError>().map(|error| error.code.as_str()),
                "message": error.to_string(),
            }),
        });
    }
    json!({"enabled": state.enabled.get(), "events": &*state.events.borrow(), "results": results})
}

#[tokio::test]
async fn a_ready_durability_check_does_not_disable_search_inline() {
    let state = Rc::new(Harness {
        enabled: Cell::new(true),
        events: RefCell::default(),
        failure: RefCell::default(),
        defer: false,
    });
    let coordinator = TranscriptSearchSettingsCoordinator::new(state.clone(), state.clone());
    let mut rebuild = std::pin::pin!(coordinator.rebuild());
    assert!(futures::poll!(&mut rebuild).is_pending());
    assert_eq!(*state.events.borrow(), [json!("confirm")]);
    rebuild.await.unwrap();
    assert_eq!(
        *state.events.borrow(),
        [json!("confirm"), json!("delete"), json!("start")]
    );
}

#[test]
fn lifecycle_and_persistence_order_match_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cases =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/search-settings-coordinator");
    replay(cases, |function, args| {
        if function != "runSettingsScript" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let script = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        Ok(runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), run_script(script))
                .await
                .unwrap()
        }))
    });
}
