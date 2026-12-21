use garcon_contract::cli_runtime_paths::RuntimeSelection;
use serde::{Deserialize, Serialize};

use crate::output::shell_quote::shell_quote;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliConnectionOptions {
    pub config_dir: String,
    pub runtime: RuntimeSelection,
}

pub fn connection_option_entries(connection: &CliConnectionOptions) -> Vec<(&str, &str)> {
    let runtime = match connection.runtime {
        RuntimeSelection::Auto => "auto",
        RuntimeSelection::Controller => "controller",
        RuntimeSelection::Executor => "executor",
    };
    vec![
        ("--config-dir", connection.config_dir.as_str()),
        ("--runtime", runtime),
    ]
}

pub fn connection_command_prefix(connection: &CliConnectionOptions) -> Vec<String> {
    std::iter::once("garcon-cli".into())
        .chain(
            connection_option_entries(connection)
                .into_iter()
                .flat_map(|(flag, value)| [flag.to_owned(), shell_quote(value)]),
        )
        .collect()
}
