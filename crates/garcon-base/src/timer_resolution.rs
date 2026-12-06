//! Process-wide timer resolution for the native server runtimes.

use std::sync::Mutex;

struct TimerResolution {
    users: Mutex<usize>,
    begin: fn() -> bool,
    end: fn(),
}

static PROCESS_TIMER: TimerResolution = TimerResolution {
    users: Mutex::new(0),
    begin: begin_period,
    end: end_period,
};

/// Keeps the Windows 1 ms timer request active until the last guard drops.
/// If Windows refuses the request, the guard does not hold a reference.
#[must_use = "the timer request is held only for the lifetime of the guard"]
pub struct HighResolutionTimerGuard {
    timer: &'static TimerResolution,
    acquired: bool,
}

impl HighResolutionTimerGuard {
    pub fn acquire() -> Self {
        Self::acquire_with(&PROCESS_TIMER)
    }

    fn acquire_with(timer: &'static TimerResolution) -> Self {
        let mut users = timer
            .users
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let acquired = *users != 0 || (timer.begin)();
        if acquired {
            *users += 1;
        }
        Self { timer, acquired }
    }
}

impl Drop for HighResolutionTimerGuard {
    fn drop(&mut self) {
        if !self.acquired {
            return;
        }
        let mut users = self
            .timer
            .users
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *users -= 1;
        if *users == 0 {
            (self.timer.end)();
        }
    }
}

#[cfg(windows)]
fn begin_period() -> bool {
    use windows_sys::Win32::Media::{TIMERR_NOERROR, timeBeginPeriod};

    // SAFETY: the period is a scalar in milliseconds. The caller serializes
    // requests and pairs each successful request with the same period on release.
    (unsafe { timeBeginPeriod(1) }) == TIMERR_NOERROR
}

#[cfg(windows)]
fn end_period() {
    use windows_sys::Win32::Media::timeEndPeriod;

    // SAFETY: the serialized last release matches a successful request for 1 ms.
    unsafe { timeEndPeriod(1) };
}

#[cfg(not(windows))]
fn begin_period() -> bool {
    true
}

#[cfg(not(windows))]
fn end_period() {}

#[cfg(test)]
mod tests {
    use std::sync::{
        TryLockError,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    };

    use super::*;

    static SUCCEED: AtomicBool = AtomicBool::new(true);
    static BEGINS: AtomicUsize = AtomicUsize::new(0);
    static ENDS: AtomicUsize = AtomicUsize::new(0);
    static TEST_TIMER: TimerResolution = TimerResolution {
        users: Mutex::new(0),
        begin: || {
            assert!(matches!(
                TEST_TIMER.users.try_lock(),
                Err(TryLockError::WouldBlock)
            ));
            BEGINS.fetch_add(1, Relaxed);
            SUCCEED.load(Relaxed)
        },
        end: || {
            assert!(matches!(
                TEST_TIMER.users.try_lock(),
                Err(TryLockError::WouldBlock)
            ));
            ENDS.fetch_add(1, Relaxed);
        },
    };

    #[test]
    fn only_successful_first_and_last_users_change_the_timer_period() {
        let first = HighResolutionTimerGuard::acquire_with(&TEST_TIMER);
        assert!(first.acquired);
        assert_eq!(BEGINS.load(Relaxed), 1);
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let second = HighResolutionTimerGuard::acquire_with(&TEST_TIMER);
                    assert!(second.acquired);
                    assert_eq!(*TEST_TIMER.users.lock().unwrap(), 2);
                    assert_eq!(BEGINS.load(Relaxed), 1);
                    drop(second);
                })
                .join()
                .unwrap();
        });
        assert_eq!(*TEST_TIMER.users.lock().unwrap(), 1);
        assert_eq!(ENDS.load(Relaxed), 0);
        drop(first);
        assert_eq!(*TEST_TIMER.users.lock().unwrap(), 0);
        assert_eq!(ENDS.load(Relaxed), 1);

        SUCCEED.store(false, Relaxed);
        let refused = HighResolutionTimerGuard::acquire_with(&TEST_TIMER);
        assert!(!refused.acquired);
        assert_eq!(*TEST_TIMER.users.lock().unwrap(), 0);
        assert_eq!(BEGINS.load(Relaxed), 2);

        SUCCEED.store(true, Relaxed);
        let retry = HighResolutionTimerGuard::acquire_with(&TEST_TIMER);
        assert!(retry.acquired);
        assert_eq!(BEGINS.load(Relaxed), 3);
        drop(refused);
        assert_eq!(*TEST_TIMER.users.lock().unwrap(), 1);
        assert_eq!(ENDS.load(Relaxed), 1);
        drop(retry);
        assert_eq!(*TEST_TIMER.users.lock().unwrap(), 0);
        assert_eq!(ENDS.load(Relaxed), 2);
    }
}
