use std::{collections::HashMap, time::Duration};

use tokio::time::Instant;

const SESSION_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const GLOBAL_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

pub struct NativePathDiscoveryRefreshLimiter {
    session_interval: Duration,
    global_interval: Duration,
    sessions: HashMap<String, Instant>,
    last_refresh_at: Option<Instant>,
}

impl Default for NativePathDiscoveryRefreshLimiter {
    fn default() -> Self {
        Self::with_intervals(SESSION_REFRESH_INTERVAL, GLOBAL_REFRESH_INTERVAL)
    }
}

impl NativePathDiscoveryRefreshLimiter {
    pub fn new(session_interval_ms: f64, global_interval_ms: f64) -> Self {
        let interval =
            |ms: f64| Duration::try_from_secs_f64(ms.max(0.0) / 1000.0).unwrap_or(Duration::MAX);
        Self::with_intervals(interval(session_interval_ms), interval(global_interval_ms))
    }

    fn with_intervals(session_interval: Duration, global_interval: Duration) -> Self {
        Self {
            session_interval,
            global_interval,
            sessions: HashMap::new(),
            last_refresh_at: None,
        }
    }

    pub fn accept(&mut self, agent_session_id: &str) -> bool {
        self.accept_at(agent_session_id, Instant::now())
    }

    pub(super) fn recently_refreshed(&self, agent_session_id: &str) -> bool {
        self.sessions.contains_key(agent_session_id)
    }

    fn accept_at(&mut self, agent_session_id: &str, now: Instant) -> bool {
        self.sessions.retain(|_, refreshed_at| {
            now.checked_duration_since(*refreshed_at)
                .is_some_and(|elapsed| elapsed < self.session_interval)
        });
        if self.sessions.contains_key(agent_session_id) {
            return false;
        }
        if self
            .last_refresh_at
            .and_then(|last| now.checked_duration_since(last))
            .is_some_and(|elapsed| elapsed < self.global_interval)
        {
            return false;
        }
        self.last_refresh_at = Some(now);
        self.sessions.insert(agent_session_id.to_owned(), now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_repeated_native_path_discovery_refresh_requests() {
        let mut limiter = NativePathDiscoveryRefreshLimiter::default();
        let start = Instant::now();
        assert!(limiter.accept_at("first", start));
        assert!(!limiter.accept_at("first", start + Duration::from_millis(29_999)));
        assert!(limiter.accept_at("first", start + Duration::from_millis(30_000)));
    }

    #[test]
    fn lets_another_session_request_a_refresh_after_the_global_minimum_interval() {
        let mut limiter = NativePathDiscoveryRefreshLimiter::default();
        let start = Instant::now();
        assert!(limiter.accept_at("first", start));
        assert!(!limiter.accept_at("second", start + Duration::from_millis(999)));
        assert!(limiter.accept_at("second", start + Duration::from_millis(1_000)));
        assert!(!limiter.accept_at("first", start + Duration::from_millis(1_001)));
    }

    #[test]
    fn discards_refresh_times_ahead_of_the_current_clock() {
        let mut limiter = NativePathDiscoveryRefreshLimiter::default();
        let start = Instant::now();
        assert!(limiter.accept_at("first", start + Duration::from_millis(1_000)));
        assert!(limiter.accept_at("first", start + Duration::from_millis(999)));
    }

    #[test]
    fn permits_refresh_at_the_fractional_interval_boundary() {
        let mut limiter = NativePathDiscoveryRefreshLimiter::new(1.5, 0.25);
        let start = Instant::now();
        assert!(limiter.accept_at("first", start));
        assert!(!limiter.accept_at("second", start + Duration::from_micros(249)));
        assert!(limiter.accept_at("second", start + Duration::from_micros(250)));
        assert!(!limiter.accept_at("first", start + Duration::from_micros(1499)));
        assert!(limiter.accept_at("first", start + Duration::from_micros(1500)));
    }
}
