use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

thread_local! {
    static TIME_ORIGIN: Cell<Option<(tokio::time::Instant, SystemTime)>> = const { Cell::new(None) };
}

pub fn performance_now_ms() -> f64 {
    let now = tokio::time::Instant::now();
    TIME_ORIGIN.with(|origin| {
        let started = origin.get().unwrap_or_else(|| {
            let started = (now, SystemTime::now());
            origin.set(Some(started));
            started
        });
        now.duration_since(started.0).as_secs_f64() * 1000.0
    })
}

pub fn performance_time_origin_ms() -> f64 {
    let now = tokio::time::Instant::now();
    TIME_ORIGIN.with(|origin| {
        let started = origin.get().unwrap_or_else(|| {
            let started = (now, SystemTime::now());
            origin.set(Some(started));
            started
        });
        match started.1.duration_since(UNIX_EPOCH) {
            Ok(since_epoch) => since_epoch.as_secs_f64() * 1000.0,
            Err(before_epoch) => -(before_epoch.duration().as_secs_f64() * 1000.0),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_clock_starts_near_zero() {
        assert!(performance_now_ms() < 1_000.0);
        let origin = performance_time_origin_ms();
        assert!(origin > 1_600_000_000_000.0);
    }
}
