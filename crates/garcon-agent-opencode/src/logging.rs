use garcon_base::panic_containment::contain_sync;
use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::Value;

pub(crate) fn log_fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect()
}

pub(crate) fn log_contained(logger: &dyn AgentLogger, message: &str, log: impl FnOnce()) {
    if let Err(report) = contain_sync("opencode.log", log) {
        report.log_agent(
            logger,
            "OpenCode logger panicked",
            &[("message", Value::String(message.to_owned()))],
        );
    }
}
