use std::cell::RefCell;

use garcon_base::errors::{NamedError, SharedDiagnosticError};
use garcon_interface::{
    model_discovery_error::ModelDiscoveryUnavailableError, services::RequireNativeDiscovery,
};
use garcon_js::json::Opaque;
use tokio_util::sync::CancellationToken;

use super::*;

type Warning = (String, IndexMap<String, Opaque>);

#[derive(Default)]
struct Warnings(RefCell<Vec<Warning>>);

impl AgentLogger for Warnings {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0
            .borrow_mut()
            .push((message.into(), fields.cloned().unwrap_or_default()));
    }
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
}

fn model(value: &str, label: &str) -> AgentModelOption {
    AgentModelOption {
        value: value.into(),
        label: label.into(),
        supports_images: None,
        thinking_modes: None,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

fn request(strict: bool) -> AgentCatalogRequest {
    AgentCatalogRequest {
        strict,
        require_native_discovery: None,
        signal: CancellationToken::new(),
        timeout_ms: None,
        dispatch_deadline: None,
    }
}

fn catalog(warnings: Rc<Warnings>, discover: DiscoverModels) -> ModelCatalog {
    ModelCatalog {
        logger: warnings,
        default_model: "static".into(),
        fallback_models: vec![model("static", "Fallback"), model("other", "Other")],
        requires_strict_model_discovery: false,
        generation: None,
        discover: Some(discover),
    }
}

#[tokio::test]
async fn preserves_static_models_when_non_strict_discovery_fails() {
    let warnings = Rc::new(Warnings::default());
    let catalog = catalog(
        warnings.clone(),
        Box::new(|_| Box::pin(async { Err("synthetic provider payload".into()) })),
    );
    assert_eq!(
        catalog.snapshot(request(false)).await.unwrap().models,
        catalog.fallback_models
    );
    assert_eq!(
        *warnings.0.borrow(),
        [(
            "Dynamic model discovery failed; using static models.".into(),
            IndexMap::from([(
                "code".into(),
                serde_json::Value::from("MODEL_DISCOVERY_FAILED").into()
            )])
        )]
    );
}

#[tokio::test]
async fn keeps_strict_discovery_failures_visible() {
    let warnings = Rc::new(Warnings::default());
    let mut catalog = catalog(
        warnings.clone(),
        Box::new(|_| Box::pin(async { Err("discovery failed".into()) })),
    );
    catalog.requires_strict_model_discovery = true;
    let mut native = request(false);
    native.require_native_discovery = Some(RequireNativeDiscovery);
    for request in [request(true), native] {
        assert_eq!(
            catalog.snapshot(request).await.unwrap_err().to_string(),
            "discovery failed"
        );
    }
    assert!(warnings.0.borrow().is_empty());
}

#[tokio::test]
async fn discovered_models_win_without_reordering_and_cancellation_never_falls_back() {
    let warnings = Rc::new(Warnings::default());
    let mut catalog = catalog(
        warnings.clone(),
        Box::new(|_| {
            Box::pin(async {
                Ok(vec![
                    model("dynamic", "Dynamic"),
                    model("static", "Discovered"),
                    model("dynamic", "Duplicate"),
                ])
            })
        }),
    );
    let snapshot = catalog.snapshot(request(false)).await.unwrap();
    assert_eq!(
        snapshot.models,
        [
            model("dynamic", "Dynamic"),
            model("static", "Discovered"),
            model("other", "Other")
        ]
    );
    catalog.discover = Some(Box::new(|request| {
        Box::pin(async move {
            request.signal.cancel();
            Err("provider failure after cancellation".into())
        })
    }));
    let error = catalog.snapshot(request(false)).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<NamedError>().unwrap().name,
        "AbortError"
    );
    assert!(warnings.0.borrow().is_empty());
}

#[tokio::test]
async fn wrapped_abort_name_propagates_but_message_and_code_do_not_cancel() {
    for name in ["AbortError", "Error"] {
        let warnings = Rc::new(Warnings::default());
        let catalog = catalog(
            warnings.clone(),
            Box::new(move |_| {
                Box::pin(async move {
                    Err(SharedDiagnosticError::from_diagnostic(NamedError {
                        name: name.into(),
                        message: "AbortError".into(),
                        code: Some("AbortError".into()),
                    })
                    .into())
                })
            }),
        );
        let request = request(false);
        let signal = request.signal.clone();
        let outcome = catalog.snapshot(request).await;
        assert!(!signal.is_cancelled());
        if name == "AbortError" {
            let error = outcome.unwrap_err();
            assert!(error.is::<SharedDiagnosticError>());
            assert_eq!(error.to_string(), "AbortError");
            assert!(warnings.0.borrow().is_empty());
        } else {
            assert_eq!(outcome.unwrap().models, catalog.fallback_models);
            assert_eq!(warnings.0.borrow().len(), 1);
        }
    }
}

#[tokio::test]
async fn preserves_discovery_abort_diagnostic_without_a_cancelled_signal() {
    let warnings = Rc::new(Warnings::default());
    let original = ModelDiscoveryUnavailableError::new("Synthetic discovery failure", vec![])
        .with_diagnostic("AbortError", "DISCOVERY_CANCELLED");
    let catalog = catalog(
        warnings.clone(),
        Box::new({
            let original = original.clone();
            move |_| {
                let original = original.clone();
                Box::pin(async move { Err(original.into()) })
            }
        }),
    );
    let request = request(false);
    let signal = request.signal.clone();
    let error = catalog.snapshot(request).await.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&original));
    assert!(!signal.is_cancelled());
    assert!(warnings.0.borrow().is_empty());
}
