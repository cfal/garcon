use std::{collections::HashSet, sync::LazyLock, time::Duration};

use garcon_base::log::AgentLogger;
use garcon_contract::agents::AgentModelOption;
use garcon_interface::resources::ExecutorResult;
use garcon_js::trim;
use indexmap::IndexMap;
use regex::Regex;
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
        Regex::new(r"^[-*][\s\x{FEFF}--\x{85}]+").expect("valid constant model bullet pattern")
    });
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^([a-zA-Z0-9][a-zA-Z0-9._:/+-]*)(?:[\s\x{FEFF}--\x{85}]+[-\x{2013}\x{2014}]",
            r"[\s\x{FEFF}--\x{85}]+([^\n\r\x{2028}\x{2029}]+)",
            r"|[\s\x{FEFF}--\x{85}]+\(([^\n\r\x{2028}\x{2029}]+)\))?$",
        ))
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
                .map_or(line, |bullet| &line[bullet.end()..]);
            let model = MODEL.captures(line)?;
            let value = model.get(1)?.as_str();
            if ["model", "models", "available"]
                .iter()
                .any(|heading| value.eq_ignore_ascii_case(heading))
                || !seen.insert(value)
            {
                return None;
            }
            let label = model
                .get(2)
                .or_else(|| model.get(3))
                .map_or_else(|| title_case(value), |label| trim(label.as_str()).into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_model_lines_with_ecmascript_white_space() {
        let models = parse_cursor_models_output(
            "- gpt-5\u{FEFF}\u{2014}\u{FEFF}GPT Five\ngpt-6\u{85}- Six\n",
        );
        let models: Vec<_> = models
            .iter()
            .map(|model| (model.value.as_str(), model.label.as_str()))
            .collect();
        assert_eq!(models, [("gpt-5", "GPT Five")]);
    }
}
