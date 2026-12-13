use garcon_base::{
    interactive_deadline::SENT_READ_GRACE_MS, performance_clock::performance_now_ms,
};
use garcon_interface::resources::ExecutorCallOptions;
use tokio_util::sync::CancellationToken;

pub fn read_before(
    deadline: Option<f64>,
    signal: Option<CancellationToken>,
) -> ExecutorCallOptions {
    read_before_at(deadline, signal, performance_now_ms())
}

pub(crate) fn read_before_at(
    deadline: Option<f64>,
    signal: Option<CancellationToken>,
    now_ms: f64,
) -> ExecutorCallOptions {
    let timeout_ms = deadline.map(|deadline| {
        let remaining = (deadline + SENT_READ_GRACE_MS - now_ms).ceil();
        if remaining.is_nan() {
            remaining
        } else {
            remaining.max(1.0)
        }
    });
    ExecutorCallOptions {
        signal,
        dispatch_deadline: deadline,
        timeout_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::interactive_deadline::interactive_deadline_at;

    #[test]
    fn reads_share_the_same_deadline_and_once_sent_use_its_remaining_grace() {
        let signal = CancellationToken::new();
        let deadline = interactive_deadline_at(1_000.0);
        assert_eq!(deadline, 21_000.0);
        for (now, desired) in [(1_000.0, 25_000.0), (23_000.5, 3_000.0), (26_001.0, 1.0)] {
            let read = read_before_at(Some(deadline), Some(signal.clone()), now);
            assert_eq!(read.dispatch_deadline, Some(deadline));
            assert_eq!(read.timeout_ms, Some(desired));
            assert!(!read.signal.unwrap().is_cancelled());
        }
        let unbounded = read_before_at(None, Some(signal.clone()), 23_000.0);
        assert_eq!(unbounded.dispatch_deadline, None);
        assert_eq!(unbounded.timeout_ms, None);
        signal.cancel();
        assert!(unbounded.signal.unwrap().is_cancelled());
    }

    #[test]
    fn preserves_a_nan_timeout_and_an_absent_signal() {
        let read = read_before_at(Some(21_000.0), None, f64::NAN);
        assert_eq!(read.dispatch_deadline, Some(21_000.0));
        assert!(read.timeout_ms.is_some_and(f64::is_nan));
        assert!(read.signal.is_none());
    }
}
