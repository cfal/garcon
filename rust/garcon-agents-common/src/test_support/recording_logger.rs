use std::cell::RefCell;

use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Default)]
pub struct RecordingLogger {
    calls: RefCell<Vec<(LogLevel, String, Value)>>,
    recorded: Notify,
}

impl RecordingLogger {
    fn record(&self, level: LogLevel, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        let fields = fields.map_or(Value::Null, |fields| {
            Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), value.as_value().clone()))
                    .collect(),
            )
        });
        self.calls
            .borrow_mut()
            .push((level, message.to_owned(), fields));
        self.recorded.notify_one();
    }

    pub fn calls(&self) -> Vec<(LogLevel, String, Value)> {
        self.calls.borrow().clone()
    }

    pub fn warnings(&self) -> Vec<(String, Value)> {
        self.calls
            .borrow()
            .iter()
            .filter(|(level, _, _)| *level == LogLevel::Warn)
            .map(|(_, message, fields)| (message.clone(), fields.clone()))
            .collect()
    }

    pub fn has(&self, pattern: impl Fn(&str, &Value) -> bool) -> bool {
        self.calls
            .borrow()
            .iter()
            .any(|(_, message, fields)| pattern(message, fields))
    }

    pub async fn wait_for(&self, pattern: impl Fn(&str, &Value) -> bool) {
        while !self.has(&pattern) {
            self.recorded.notified().await;
        }
    }

    pub fn diagnostics(&self) -> String {
        let calls = self.calls.borrow();
        let calls = calls
            .iter()
            .map(|(level, message, fields)| json!([format!("{level:?}"), message, fields]))
            .collect::<Vec<_>>();
        serde_json::to_string(&calls).unwrap()
    }
}

impl AgentLogger for RecordingLogger {
    fn debug(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(LogLevel::Debug, message, fields);
    }

    fn info(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(LogLevel::Info, message, fields);
    }

    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(LogLevel::Warn, message, fields);
    }

    fn error(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.record(LogLevel::Error, message, fields);
    }
}
