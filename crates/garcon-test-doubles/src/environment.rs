use std::collections::HashMap;

use garcon_interface::{host::AgentEnvironmentReader, resources::ExecutorResult};

#[derive(Default)]
pub struct TestEnvironment(HashMap<String, String>);

impl TestEnvironment {
    pub fn new<K: Into<String>, V: Into<String>>(values: impl IntoIterator<Item = (K, V)>) -> Self {
        Self(
            values
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }
}

impl AgentEnvironmentReader for TestEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(self.0.get(name).cloned())
    }
}
