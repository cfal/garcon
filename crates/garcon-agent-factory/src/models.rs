use std::{
    cell::{Cell, RefCell},
    process::Stdio,
    rc::Rc,
    sync::LazyLock,
};

use futures::FutureExt;
use garcon_agents_common::{
    lifecycle::process_group::{ProcessGroupChild, warn_sweep_failure},
    shared::shared_probe::{InFlightProbes, SharedProbe, shared_probe},
};
use garcon_base::event_loop::microtask_hop;
use garcon_contract::{agents::AgentModelOption, models::FACTORY_MODELS};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, trim};
use indexmap::IndexMap;
use regex::Regex;
use tokio::process::Command;

use crate::{
    config::FactoryConfig, env::build_factory_cli_env,
    model_id::infer_factory_model_supports_images,
};

const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;

#[derive(Clone)]
pub struct FactoryModelMetadata {
    pub supports_images: bool,
    pub reasoning_efforts: Option<Vec<String>>,
}

#[derive(Clone)]
pub struct FactoryModelCatalog {
    pub default_model: String,
    pub metadata: IndexMap<String, FactoryModelMetadata>,
    pub options: Vec<AgentModelOption>,
}

struct FactoryHelpCatalog {
    default_model: String,
    options: Vec<(String, String)>,
    reasoning_by_label: IndexMap<String, Vec<String>>,
}

fn model_option(value: String, label: String, supports_images: Option<bool>) -> AgentModelOption {
    AgentModelOption {
        value,
        label,
        supports_images,
        thinking_modes: None,
        is_local: None,
        api_provider_id: None,
        endpoint_id: None,
        raw_model: None,
        protocol: None,
    }
}

fn build_fallback_catalog() -> FactoryModelCatalog {
    let mut metadata = IndexMap::new();
    let options = FACTORY_MODELS
        .options
        .iter()
        .map(|option| {
            metadata.insert(
                option.value.to_owned(),
                FactoryModelMetadata {
                    supports_images: option.supports_images.unwrap_or(false),
                    reasoning_efforts: None,
                },
            );
            model_option(
                option.value.to_owned(),
                option.label.to_owned(),
                option.supports_images,
            )
        })
        .collect();
    FactoryModelCatalog {
        default_model: FACTORY_MODELS.default.to_owned(),
        metadata,
        options,
    }
}

async fn read_factory_help_output(config: &FactoryConfig) -> ExecutorResult<String> {
    let mut command = Command::new(config.binary()?);
    command
        .args(["exec", "--help"])
        .env_clear()
        .envs(build_factory_cli_env(false, None))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.kill_on_drop(true);
    let output = ProcessGroupChild::spawn(command)
        .await?
        .wait_with_output(warn_sweep_failure)
        .await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.strip_prefix('\u{feff}').unwrap_or(&stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.strip_prefix('\u{feff}').unwrap_or(&stderr);
        let details = trim(if stderr.is_empty() { stdout } else { stderr });
        let code = exit_code(output.status);
        return Err(if details.is_empty() {
            format!("Factory help failed with code {code}")
        } else {
            format!("Factory help failed with code {code}: {details}")
        }
        .into());
    }
    Ok(stdout.to_owned())
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

static MODEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^[\s\x{FEFF}--\x{85}]{2}([^\s\x{FEFF}--\x{85}]+)[\s\x{FEFF}--\x{85}]{2,}",
        r"([^\n\r\x{2028}\x{2029}]+?)[\s\x{FEFF}--\x{85}]*$",
    ))
    .expect("model listing pattern")
});
static DETAILS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^[\s\x{FEFF}--\x{85}]{2}- ([^\n\r\x{2028}\x{2029}]+?): supports reasoning: (Yes|No); ",
        r"supported: \[([^\n\r\x{2028}\x{2029}]*?)\]; default: ([^\n\r\x{2028}\x{2029}]+)",
        r"[\s\x{FEFF}--\x{85}]*$",
    ))
    .expect("model details pattern")
});
static DEFAULT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\((?i-u:default)\)[\s\x{FEFF}--\x{85}]*$").expect("model default pattern")
});
static LABEL_DEFAULT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\s\x{FEFF}--\x{85}]+\((?i-u:default)\)[\s\x{FEFF}--\x{85}]*$")
        .expect("labeled default pattern")
});

enum Section {
    Models,
    Details,
}

fn parse_factory_help_output(raw: &str) -> FactoryHelpCatalog {
    let mut options = Vec::new();
    let mut reasoning_by_label = IndexMap::new();
    let mut default_model = FACTORY_MODELS.default.to_owned();
    let mut section = None;
    for line in raw.split('\n') {
        if line.starts_with("Available Models:") || line.starts_with("Custom Models:") {
            section = Some(Section::Models);
            continue;
        }
        if line.starts_with("Model details:") {
            section = Some(Section::Details);
            continue;
        }
        match section {
            Some(Section::Models) => {
                let fields = MODEL
                    .captures(line)
                    .and_then(|entry| Some((entry.get(1)?.as_str(), entry.get(2)?.as_str())));
                if let Some((value, raw_label)) = fields {
                    let label = LABEL_DEFAULT_TAG
                        .find(raw_label)
                        .map_or(raw_label, |tag| &raw_label[..tag.start()]);
                    if DEFAULT_TAG.is_match(raw_label) {
                        default_model = value.to_owned();
                    }
                    options.push((value.to_owned(), trim(label).to_owned()));
                } else if !options.is_empty() && trim(line).is_empty() {
                    section = None;
                }
            }
            Some(Section::Details) => {
                let fields = DETAILS
                    .captures(line)
                    .and_then(|entry| Some((entry.get(1)?.as_str(), entry.get(3)?.as_str())));
                if let Some((label, supported)) = fields {
                    reasoning_by_label.insert(
                        trim(label).to_owned(),
                        supported
                            .split(',')
                            .map(trim)
                            .filter(|effort| !effort.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    );
                } else if !reasoning_by_label.is_empty() && trim(line).is_empty() {
                    section = None;
                }
            }
            None => {}
        }
    }
    if options.is_empty() {
        options.extend(
            FACTORY_MODELS
                .options
                .iter()
                .map(|entry| (entry.value.to_owned(), entry.label.to_owned())),
        );
    }
    FactoryHelpCatalog {
        default_model,
        options,
        reasoning_by_label,
    }
}

fn merge_factory_models(help: FactoryHelpCatalog) -> FactoryModelCatalog {
    let mut metadata = IndexMap::new();
    let options: Vec<_> = help
        .options
        .into_iter()
        .map(|(value, label)| {
            let supports_images = FACTORY_MODELS
                .options
                .iter()
                .find(|entry| entry.value == value)
                .map_or_else(
                    || infer_factory_model_supports_images(&value),
                    |entry| entry.supports_images.unwrap_or(false),
                );
            metadata.insert(
                value.clone(),
                FactoryModelMetadata {
                    supports_images,
                    reasoning_efforts: Some(
                        help.reasoning_by_label
                            .get(&label)
                            .cloned()
                            .unwrap_or_default(),
                    ),
                },
            );
            model_option(value, label, Some(supports_images))
        })
        .collect();
    let default_model = if options
        .iter()
        .any(|option| option.value == help.default_model)
    {
        help.default_model
    } else {
        FACTORY_MODELS.default.to_owned()
    };
    FactoryModelCatalog {
        default_model,
        metadata,
        options,
    }
}

async fn load_factory_model_catalog(config: &FactoryConfig) -> FactoryModelCatalog {
    match read_factory_help_output(config).await {
        Ok(output) => merge_factory_models(parse_factory_help_output(&output)),
        Err(_) => build_fallback_catalog(),
    }
}

struct State {
    config: Rc<FactoryConfig>,
    clock: Rc<dyn Clock>,
    cached: RefCell<Option<(FactoryModelCatalog, i64)>>,
    inflight: RefCell<Option<SharedProbe<FactoryModelCatalog>>>,
    probes: InFlightProbes<FactoryModelCatalog>,
    next_probe: Cell<u64>,
}

pub struct FactoryModelCatalogService(Rc<State>);

impl FactoryModelCatalogService {
    pub fn new(config: Rc<FactoryConfig>, clock: Rc<dyn Clock>) -> Self {
        Self(Rc::new(State {
            config,
            clock,
            cached: RefCell::default(),
            inflight: RefCell::default(),
            probes: Rc::default(),
            next_probe: Cell::default(),
        }))
    }

    pub async fn get_catalog(&self, force_refresh: bool) -> ExecutorResult<FactoryModelCatalog> {
        if !force_refresh {
            if let Some((catalog, _)) =
                self.0.cached.borrow().as_ref().filter(|(_, at)| {
                    self.0.clock.now_ms().saturating_sub(*at) < MODEL_CACHE_TTL_MS
                })
            {
                return Ok(catalog.clone());
            }
            let running = self.0.inflight.borrow().clone();
            if let Some(running) = running {
                return running.await;
            }
        }
        let id = self.0.next_probe.get();
        self.0.next_probe.set(id + 1);
        let state = self.0.clone();
        let running = shared_probe(&self.0.probes, &id.to_string(), || {
            async move {
                let catalog = load_factory_model_catalog(&state.config).await;
                microtask_hop().await;
                state
                    .cached
                    .replace(Some((catalog.clone(), state.clock.now_ms())));
                state.inflight.replace(None);
                Ok(catalog)
            }
            .boxed_local()
        });
        self.0.inflight.replace(Some(running.clone()));
        running.await
    }

    pub async fn get_models(&self, force_refresh: bool) -> ExecutorResult<Vec<AgentModelOption>> {
        Ok(self.get_catalog(force_refresh).await?.options)
    }

    pub async fn get_default_model(&self, force_refresh: bool) -> ExecutorResult<String> {
        Ok(self.get_catalog(force_refresh).await?.default_model)
    }

    pub async fn get_model_metadata(
        &self,
        model: &str,
    ) -> ExecutorResult<Option<FactoryModelMetadata>> {
        if model.is_empty() {
            return Ok(None);
        }
        Ok(self.get_catalog(false).await?.metadata.shift_remove(model))
    }
}

#[cfg(test)]
mod help_output_tests {
    use super::*;

    #[test]
    fn reads_model_listings_with_ecmascript_white_space_and_ascii_case() {
        let catalog = parse_factory_help_output(
            "Available Models:\n\u{FEFF}\u{FEFF}gpt-5\u{FEFF}\u{FEFF}GPT 5 (DEFAULT)\u{FEFF}\n\u{85}\u{85}gpt-6  Six\n",
        );
        assert_eq!(catalog.default_model, "gpt-5");
        assert_eq!(catalog.options, [("gpt-5".to_owned(), "GPT 5".to_owned())]);
    }
}
