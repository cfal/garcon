//! Local runtime roles and the executor's storage directory.

use garcon_js::path::native;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    Controller,
    Executor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeSelection {
    Auto,
    Controller,
    Executor,
}

pub fn executor_data_directory(config_dir: &str) -> String {
    native::join(&[config_dir, "executor"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_the_executor_data_directory_to_the_config_root() {
        let path = std::path::Path::new("config");
        assert_eq!(
            executor_data_directory("config"),
            path.join("executor").to_str().unwrap()
        );
    }
}
