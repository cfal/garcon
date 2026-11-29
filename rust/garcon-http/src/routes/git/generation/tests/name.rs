use std::cell::Cell;

use super::*;

const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Default)]
struct NoModels;

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for NoModels {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        Ok(Default::default())
    }
    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        Ok(Default::default())
    }
    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        Ok(vec![])
    }
}

async fn suggest(saved: bool, answer: &'static str, previous: &str) -> (StatusCode, Value, usize) {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default()).await.unwrap();
        if saved {
            settings.set_ui_settings(json!({"chatTitle": {
                "executorId":EXECUTOR, "agentId":"codex", "model":"synthetic-model", "enabled":false,
            }}).as_object().unwrap()).await.unwrap();
        }
        let calls = Rc::new(Cell::new(0));
        let invoked = calls.clone();
        let route = name_route(settings, Rc::new(NoModels), |agent, executor| {
            assert_eq!((agent, executor), ("codex", EXECUTOR));
            false
        }, async move |_, options| {
            assert_eq!(options.agent_id, "codex");
            assert_eq!(options.executor_id, Some(EXECUTOR));
            assert_eq!(options.model, Some("synthetic-model"));
            invoked.set(invoked.get() + 1);
            Ok(answer.to_owned())
        });
        let (status, body) = post_route(&route, NAME, json!({"description":"", "previousName": previous}), CancellationToken::new()).await;
        (status, body, calls.get())
    }).await
}

#[tokio::test]
async fn accepts_a_single_clearly_formatted_suggestion_without_an_extra_model_request() {
    for answer in [
        "Picker-Review",
        "\"Picker-Review\".",
        "`picker-review`",
        "picker-review.",
    ] {
        assert_eq!(
            suggest(true, answer, "").await,
            (StatusCode::OK, json!({"name":"picker-review"}), 1)
        );
    }
}

#[tokio::test]
async fn fails_explicitly_for_unavailable_models_invalid_output_or_a_repeated_suggestion() {
    let (status, body, calls) = suggest(false, "", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        "No title generation model is configured or ready."
    );
    assert_eq!(calls, 0);
    for answer in [
        "",
        "../unsafe",
        "my-name\nother-name",
        "Name: picker-review",
        "\"Previous-Name\".",
        "\u{212a}ey-review",
    ] {
        let (status, body, calls) = suggest(true, answer, "previous-name").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}: {body}");
        assert_eq!(body["error"], "The model did not return a usable new name.");
        assert_eq!(calls, 1);
    }
}
