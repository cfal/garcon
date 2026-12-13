use crate::performance_clock::performance_now_ms;

pub const INTERACTIVE_EXECUTOR_WAIT_MS: f64 = 20_000.0;
pub const SENT_READ_GRACE_MS: f64 = 5_000.0;

pub fn interactive_deadline() -> f64 {
    interactive_deadline_at(performance_now_ms())
}

pub fn interactive_deadline_at(now_ms: f64) -> f64 {
    now_ms + INTERACTIVE_EXECUTOR_WAIT_MS
}
