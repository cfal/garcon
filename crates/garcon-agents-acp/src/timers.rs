use std::time::Duration;

pub(super) fn delay(ms: f64) -> Duration {
    if ms.is_finite() && ms > 0.0 {
        Duration::from_millis(ms.trunc() as u64)
    } else {
        Duration::ZERO
    }
}
