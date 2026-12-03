use garcon_base::panic_containment::contain_sync;
use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::Value;

/// The fields of a log line of the original: `{ key: value, ... }` in the
/// order it writes them.
pub fn log_fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect()
}

/// Writes an ordinary log line where an unwinding logger would skip work that
/// must still happen. A logger that panics is reported through `log_agent`,
/// which falls back to the process log.
pub fn log_contained(logger: &dyn AgentLogger, message: &str, log: impl FnOnce()) {
    if let Err(report) = contain_sync("opencode.log", log) {
        report.log_agent(
            logger,
            "OpenCode logger panicked",
            &[("message", Value::String(message.to_owned()))],
        );
    }
}
