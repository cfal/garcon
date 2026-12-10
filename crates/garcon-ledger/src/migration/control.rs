use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::{Connection, InterruptHandle};
use tokio_util::sync::CancellationToken;

use super::failure::MigrationFailure;

const MAX_PACING_PAUSE: Duration = Duration::from_secs(2);
const PACING_SLICE: Duration = Duration::from_millis(20);

pub struct BuildControl {
    cancelled: AtomicBool,
    unpaced: AtomicBool,
    paused: AtomicBool,
    duty_cycle_percent: u32,
    interrupts: Mutex<Vec<InterruptHandle>>,
    cancellation: CancellationToken,
}

impl BuildControl {
    pub fn new(duty_cycle_percent: u32) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            unpaced: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            duty_cycle_percent: duty_cycle_percent.clamp(1, 100),
            interrupts: Mutex::default(),
            cancellation: CancellationToken::new(),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancellation.cancel();
        for handle in self
            .interrupts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            handle.interrupt();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    pub fn gate(&self) {
        self.pace(Duration::ZERO);
    }

    pub fn hurry(&self) {
        self.unpaced.store(true, Ordering::Release);
    }

    pub fn is_hurried(&self) -> bool {
        self.unpaced.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn check(&self) -> Result<(), MigrationFailure> {
        if self.is_cancelled() {
            Err(MigrationFailure::cancelled())
        } else {
            Ok(())
        }
    }

    pub fn watch(&self, db: &Connection) -> Result<(), MigrationFailure> {
        let handle = db.get_interrupt_handle();
        let mut interrupts = self
            .interrupts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_cancelled() {
            handle.interrupt();
        }
        interrupts.push(handle);
        drop(interrupts);
        self.check()
    }

    pub fn interrupted(&self, failure: MigrationFailure) -> MigrationFailure {
        if self.is_cancelled() {
            MigrationFailure::cancelled()
        } else {
            failure
        }
    }

    pub fn pace(&self, worked: Duration) {
        let hurried = || self.unpaced.load(Ordering::Acquire);
        let idle = if self.duty_cycle_percent >= 100 {
            Duration::ZERO
        } else {
            worked.saturating_mul(100 - self.duty_cycle_percent) / self.duty_cycle_percent
        };
        let deadline = Instant::now() + idle.min(MAX_PACING_PAUSE);
        while !self.is_cancelled() && !hurried() {
            let now = Instant::now();
            if now >= deadline && !self.paused.load(Ordering::Acquire) {
                break;
            }
            let slice = if now >= deadline {
                PACING_SLICE
            } else {
                (deadline - now).min(PACING_SLICE)
            };
            std::thread::sleep(slice);
        }
    }
}
