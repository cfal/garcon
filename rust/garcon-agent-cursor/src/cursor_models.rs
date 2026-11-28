//! Ports `agents/cursor/cursor-models.ts`.

use std::{collections::HashSet, sync::LazyLock, time::Duration};

use garcon_contract::agents::AgentModelOption;
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::trim;
use indexmap::IndexMap;
use regress::Regex;
use serde_json::json;

use crate::{cli_process, config::CursorConfig};

fn title_case(value: &str) -> String {
    if value == "auto" {
        return "Auto".into();
    }
    value
        .split(['-', '_', '/'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(characters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_cursor_models_output(output: &str) -> Vec<AgentModelOption> {
    static BULLET: LazyLock<Regex> = LazyLock::new(|| {
        // INFALLIBLE: This is the original's fixed bullet pattern.
        Regex::new(r"^[-*]\s+").expect("valid constant model bullet pattern")
    });
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        // INFALLIBLE: This is the original's fixed model line pattern.
        Regex::new(r"^([a-zA-Z0-9][a-zA-Z0-9._:/+-]*)(?:\s+[-\u2013\u2014]\s+(.+)|\s+\((.+)\))?$")
            .expect("valid constant model line pattern")
    });
    let mut seen = HashSet::new();
    output
        .split('\n')
        .filter_map(|line| {
            let line = trim(line);
            if line.is_empty() || line.to_ascii_lowercase().contains("no models available") {
                return None;
            }
            let line = BULLET
                .find(line)
                .map_or(line, |bullet| &line[bullet.range.end..]);
            let model = MODEL.find(line)?;
            let value = &line[model.group(1)?];
            if ["model", "models", "available"]
                .iter()
                .any(|heading| value.eq_ignore_ascii_case(heading))
                || !seen.insert(value)
            {
                return None;
            }
            let label = model
                .group(2)
                .or_else(|| model.group(3))
                .map_or_else(|| title_case(value), |range| trim(&line[range]).into());
            Some(AgentModelOption {
                value: value.into(),
                label,
                supports_images: Some(false),
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            })
        })
        .collect()
}

async fn run_cursor_models(config: &CursorConfig) -> ExecutorResult<String> {
    let output = cli_process::output(config, &["models"], Duration::from_secs(10)).await?;
    let code = output.exit?;
    if code != 0 {
        let detail = trim(if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        });
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        return Err(format!("Cursor model discovery failed with code {code}{detail}").into());
    }
    Ok(output.stdout)
}

pub async fn get_cursor_models(
    config: &CursorConfig,
    logger: &dyn AgentLogger,
) -> Vec<AgentModelOption> {
    match run_cursor_models(config).await {
        Ok(output) => parse_cursor_models_output(&output),
        Err(error) => {
            logger.warn(
                "Cursor model discovery failed",
                Some(&IndexMap::from([(
                    "error".into(),
                    json!(error.to_string()).into(),
                )])),
            );
            vec![]
        }
    }
}
