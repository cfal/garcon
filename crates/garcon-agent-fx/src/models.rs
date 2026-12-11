use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    error::Error,
    rc::Rc,
    time::Duration,
};

use garcon_agents_common::{
    catalog::model_catalog::ModelCatalog,
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe, wait_unless_aborted},
};
use garcon_base::{event_loop::microtask_hop, log::AgentLogger};
use garcon_contract::{agents::AgentModelOption, chat_modes::ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    resources::ExecutorResult,
};
use serde_json::Value;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    cli::{
        FxCliResult, FxCliTimeout, MODELS_COMMAND, MODELS_TIMEOUT, cli_failure, parse_object,
        run_fx, unreadable,
    },
    status::FxProbes,
};

const MAX_MODELS_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_MODEL: &str = "default";
const MODEL_LISTING_REUSE: Duration = Duration::from_secs(5 * 60);
const MODEL_LISTING_FAILURE_COOLDOWN: Duration = Duration::from_secs(15);
const LADDER: [ThinkingMode; 5] = [
    ThinkingMode::Low,
    ThinkingMode::Medium,
    ThinkingMode::High,
    ThinkingMode::Xhigh,
    ThinkingMode::Max,
];

pub(crate) fn thinking_mode(effort: &str) -> Option<ThinkingMode> {
    LADDER.into_iter().find(|mode| mode.as_str() == effort)
}

fn thinking_modes(efforts: &[&str]) -> Vec<ThinkingMode> {
    let mut modes = vec![ThinkingMode::None];
    for mode in efforts.iter().filter_map(|effort| thinking_mode(effort)) {
        if !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    modes
}

fn model(value: &str, label: &str, thinking_modes: Option<Vec<ThinkingMode>>) -> AgentModelOption {
    AgentModelOption {
        value: value.to_owned(),
        label: label.to_owned(),
        supports_images: None,
        thinking_modes,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

pub(crate) fn parse_fx_models(stdout: &str) -> ExecutorResult<Vec<AgentModelOption>> {
    let value = parse_object(stdout).ok_or_else(|| unreadable(MODELS_COMMAND))?;
    let complete = value.get("more_count").is_none_or(|more| {
        garcon_js::json::as_number(more)
            .is_some_and(|number| garcon_js::is_safe_integer(number) && number == 0.0)
    });
    let ids = value.get("ids").and_then(Value::as_array);
    let (Some(ids), true) = (ids, complete) else {
        return Err(unreadable(MODELS_COMMAND));
    };
    if value.get("kind").and_then(Value::as_str) != Some("models") {
        return Err(unreadable(MODELS_COMMAND));
    }
    let details = value.get("models").and_then(Value::as_array);
    let details_by_id: HashMap<&str, &Value> = details
        .into_iter()
        .flatten()
        .filter_map(|detail| {
            let id = detail.get("id").and_then(Value::as_str)?;
            (!garcon_js::trim(id).is_empty()).then_some((id, detail))
        })
        .fold(HashMap::new(), |mut indexed, (id, detail)| {
            indexed.entry(id).or_insert(detail);
            indexed
        });
    let mut seen = HashSet::new();
    let mut options: Vec<AgentModelOption> = Vec::new();
    for id in ids {
        let id = id
            .as_str()
            .filter(|id| !garcon_js::trim(id).is_empty())
            .ok_or_else(|| unreadable(MODELS_COMMAND))?;
        if !seen.insert(id) {
            continue;
        }
        let detail = details_by_id.get(id).copied();
        let name = detail
            .and_then(|detail| detail.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let efforts: Vec<&str> = detail
            .and_then(|detail| detail.get("efforts"))
            .and_then(Value::as_array)
            .map(|efforts| efforts.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        options.push(model(
            id,
            name.unwrap_or(id),
            Some(thinking_modes(&efforts)),
        ));
    }
    Ok(options)
}

#[derive(Clone)]
struct Listing {
    result: Result<FxCliResult, FxCliTimeout>,
    listed_at: Instant,
}

impl Listing {
    fn successful(&self) -> bool {
        self.result
            .as_ref()
            .is_ok_and(|result| result.exit_code == Some(0))
    }

    fn recent(&self) -> bool {
        let limit = if self.successful() {
            MODEL_LISTING_REUSE
        } else {
            MODEL_LISTING_FAILURE_COOLDOWN
        };
        self.listed_at.elapsed() < limit
    }
}

struct ModelListings {
    probes: Rc<FxProbes>,
    in_flight: InFlightProbes<FxCliResult>,
    cached: Rc<RefCell<HashMap<String, Listing>>>,
}

impl ModelListings {
    fn new(probes: Rc<FxProbes>) -> Self {
        Self {
            probes,
            in_flight: Rc::default(),
            cached: Rc::default(),
        }
    }

    async fn list(&self, signal: Option<&CancellationToken>) -> ExecutorResult<FxCliResult> {
        let status = self.probes.status(signal).await?;
        let key = format!(
            "{}\u{1f}{}",
            status.auth,
            status.build_revision.as_deref().unwrap_or_default()
        );
        let cached = self
            .cached
            .borrow()
            .get(&key)
            .cloned()
            .filter(|listing| listing.recent());
        if let Some(cached) = cached {
            if !cached.successful() {
                return cached.result.map_err(Into::into);
            }
            drop(self.refresh(&key));
            return cached.result.map_err(Into::into);
        }
        self.refresh(&key).await
    }

    fn refresh(&self, key: &str) -> SharedProbe<FxCliResult> {
        let config = self.probes.config.clone();
        let cached = Rc::clone(&self.cached);
        let key = key.to_owned();
        let probe_key = key.clone();
        shared_probe(&self.in_flight, &probe_key, move || {
            Box::pin(async move {
                let result = run_fx(
                    &config,
                    MODELS_COMMAND,
                    &["models", "--json"],
                    MODELS_TIMEOUT,
                    MAX_MODELS_BYTES,
                    None,
                )
                .await;
                microtask_hop().await;
                let reusable = match &result {
                    Ok(listing) => Some(Ok(listing.clone())),
                    Err(error) => error.downcast_ref::<FxCliTimeout>().copied().map(Err),
                };
                let mut cached = cached.borrow_mut();
                if let Some(result) = reusable {
                    cached.insert(
                        key,
                        Listing {
                            result,
                            listed_at: Instant::now(),
                        },
                    );
                } else {
                    cached.remove(&key);
                }
                result
            })
        })
    }
}

fn listing_failure(result: &FxCliResult) -> Box<dyn Error> {
    AgentIntegrationError::new(
        Code::UNAVAILABLE,
        cli_failure(MODELS_COMMAND, result),
        true,
        None,
    )
    .into()
}

async fn parse_models_off_loop(stdout: String) -> ExecutorResult<Vec<AgentModelOption>> {
    tokio::task::spawn_blocking(move || parse_fx_models(&stdout).map_err(|_| ()))
        .await
        .map_err(|error| {
            AgentIntegrationError::new(
                Code::UNAVAILABLE,
                format!("Vercel fx model catalog parsing failed: {error}"),
                true,
                None,
            )
        })?
        .map_err(|_| unreadable(MODELS_COMMAND))
}

async fn get_models(
    listings: &ModelListings,
    signal: &CancellationToken,
) -> ExecutorResult<Vec<AgentModelOption>> {
    let result = listings.list(Some(signal)).await?;
    if result.exit_code != Some(0) {
        return Err(listing_failure(&result));
    }
    let mut models = vec![model(DEFAULT_MODEL, "Default", None)];
    models.extend(parse_models_off_loop(result.stdout).await?);
    Ok(models)
}

pub(crate) fn create_fx_catalog(probes: Rc<FxProbes>, logger: Rc<dyn AgentLogger>) -> ModelCatalog {
    let listings = Rc::new(ModelListings::new(probes));
    ModelCatalog {
        logger,
        default_model: DEFAULT_MODEL.to_owned(),
        fallback_models: Vec::new(),
        requires_strict_model_discovery: true,
        generation: None,
        discover: Some(Box::new(move |request| {
            let listings = Rc::clone(&listings);
            Box::pin(async move {
                wait_unless_aborted(
                    get_models(&listings, &request.signal),
                    Some(&request.signal),
                )
                .await
            })
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = concat!(
        "{\"kind\":\"models\",\"count\":3,\"shown_count\":3,\"more_count\":0,\"private_models_hidden\":true,",
        "\"ids\":[\"synthetic/ladder\",\"synthetic/plain\",\"synthetic/ladder\"],",
        "\"models\":[",
        "{\"id\":\"synthetic/ladder\",\"name\":\"Synthetic Ladder\",\"efforts\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\",\"instant\"],\"fast\":true,\"ultrafast\":false},",
        "{\"id\":\"synthetic/plain\",\"name\":\"\",\"efforts\":[],\"fast\":false,\"ultrafast\":false}],",
        "\"connections\":[{\"name\":\"other\",\"source\":\"settings\",\"ids\":[\"other/hidden\"]}]}"
    );

    #[test]
    fn offers_the_listed_connection_once_with_only_mapped_efforts() {
        let options = parse_fx_models(CATALOG).unwrap();
        assert_eq!(
            options
                .iter()
                .map(|option| (option.value.as_str(), option.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("synthetic/ladder", "Synthetic Ladder"),
                ("synthetic/plain", "synthetic/plain"),
            ],
            "other connections and repeated ids stay out of the catalog"
        );
        assert_eq!(
            options[0].thinking_modes,
            Some(vec![
                ThinkingMode::None,
                ThinkingMode::Low,
                ThinkingMode::Medium,
                ThinkingMode::High,
                ThinkingMode::Xhigh,
                ThinkingMode::Max,
            ]),
            "fx auto stays the default and unmapped efforts are not offered"
        );
        assert_eq!(options[1].thinking_modes, Some(vec![ThinkingMode::None]));
        assert!(
            options
                .iter()
                .all(|option| option.supports_images.is_none())
        );
    }

    #[test]
    fn accepts_a_connection_without_details_and_an_empty_catalog() {
        let options =
            parse_fx_models("{\"kind\":\"models\",\"count\":1,\"ids\":[\"synthetic/only\"]}")
                .unwrap();
        assert_eq!(options[0].label, "synthetic/only");
        assert_eq!(options[0].thinking_modes, Some(vec![ThinkingMode::None]));
        assert!(
            parse_fx_models("{\"kind\":\"models\",\"count\":0,\"ids\":[]}")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn refuses_output_that_is_not_a_complete_fx_catalog() {
        for (name, output) in [
            ("empty", String::new()),
            ("not json", "synthetic/model".to_owned()),
            ("another kind", "{\"kind\":\"status\",\"ids\":[]}".to_owned()),
            ("no ids", "{\"kind\":\"models\",\"count\":1}".to_owned()),
            ("blank id", "{\"kind\":\"models\",\"ids\":[\" \"]}".to_owned()),
            (
                "truncated",
                "{\"kind\":\"models\",\"more_count\":2,\"ids\":[\"synthetic/a\"]}".to_owned(),
            ),
            (
                "transport failure",
                "{\"kind\":\"models\",\"error\":\"could not list models: Unavailable\",\"code\":\"Unavailable\"}".to_owned(),
            ),
        ] {
            let error = parse_fx_models(&output).unwrap_err();
            assert_eq!(
                error.downcast_ref::<AgentIntegrationError>().map(|e| e.code),
                Some(Code::UNAVAILABLE),
                "{name}"
            );
        }
    }

    #[test]
    fn reads_a_complete_catalog_from_the_javascript_number_wire_parser() {
        let options = parse_fx_models(
            "{\"kind\":\"models\",\"more_count\":0.0,\"ids\":[\"synthetic/model\"]}",
        )
        .unwrap();
        assert_eq!(options.len(), 1);
        for more_count in ["0.5", "-1", "null", "\"0\""] {
            let output = format!(
                "{{\"kind\":\"models\",\"more_count\":{more_count},\"ids\":[\"synthetic/model\"]}}"
            );
            assert!(parse_fx_models(&output).is_err(), "{more_count}");
        }
    }

    #[test]
    fn maps_only_the_effort_ladder() {
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                thinking_mode(effort).map(|mode| mode.as_str()),
                Some(effort)
            );
        }
        for effort in ["auto", "none", "minimal", "instant", "ultra", "High", ""] {
            assert_eq!(thinking_mode(effort), None, "{effort}");
        }
    }
}
