use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::{Connection, InterruptHandle};

use super::failure::MigrationFailure;

const MAX_PACING_PAUSE: Duration = Duration::from_secs(2);
const PACING_SLICE: Duration = Duration::from_millis(20);

pub struct BuildControl {
    cancelled: AtomicBool,
    unpaced: AtomicBool,
    duty_cycle_percent: u32,
    interrupts: Mutex<Vec<InterruptHandle>>,
}

impl BuildControl {
    pub fn new(duty_cycle_percent: u32) -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            unpaced: AtomicBool::new(false),
            duty_cycle_percent: duty_cycle_percent.clamp(1, 100),
            interrupts: Mutex::default(),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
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

    pub fn hurry(&self) {
        self.unpaced.store(true, Ordering::Release);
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
        if self.duty_cycle_percent >= 100 || self.unpaced.load(Ordering::Acquire) {
            return;
        }
        let idle = worked.saturating_mul(100 - self.duty_cycle_percent) / self.duty_cycle_percent;
        let deadline = Instant::now() + idle.min(MAX_PACING_PAUSE);
        while !self.is_cancelled() && !self.unpaced.load(Ordering::Acquire) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(PACING_SLICE));
        }
    }
}
