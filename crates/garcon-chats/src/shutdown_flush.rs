use std::{cell::Cell, fmt, time::Duration};

use garcon_base::json_file_store::AtomicWriteProgress;
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownFlushPhase {
    JoiningMetadataClose,
    DrainingSaves,
    DrainingWrites,
    TakingWriteLock,
    WritingFinalSnapshot,
}

impl fmt::Display for ShutdownFlushPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::JoiningMetadataClose => "joining metadata close and repair",
            Self::DrainingSaves => "draining tracked saves",
            Self::DrainingWrites => "draining tracked writes",
            Self::TakingWriteLock => "taking the write lock",
            Self::WritingFinalSnapshot => "writing the final snapshot",
        })
    }
}

pub struct ShutdownFlushProgress {
    phase: Cell<(ShutdownFlushPhase, Instant)>,
    writer_entered: Cell<Option<Instant>>,
    ready: Cell<Option<Instant>>,
    atomic_write: AtomicWriteProgress,
}

pub struct ShutdownFlushSample {
    pub phase: ShutdownFlushPhase,
    pub stage: &'static str,
    pub stage_age: Duration,
    pub final_elapsed: Option<Duration>,
}

impl ShutdownFlushProgress {
    pub fn new(phase: ShutdownFlushPhase) -> Self {
        Self {
            phase: Cell::new((phase, Instant::now())),
            writer_entered: Cell::new(None),
            ready: Cell::new(None),
            atomic_write: AtomicWriteProgress::default(),
        }
    }

    pub fn set_phase(&self, phase: ShutdownFlushPhase) {
        self.phase.set((phase, Instant::now()));
    }

    pub(crate) fn enter_writer(&self) -> &AtomicWriteProgress {
        self.writer_entered.set(Some(Instant::now()));
        &self.atomic_write
    }

    pub fn result_ready(&self) {
        self.ready.set(Some(Instant::now()));
    }

    pub fn sample(&self, now: Instant) -> ShutdownFlushSample {
        let (phase, phase_since) = self.phase.get();
        let ready = self.ready.get();
        let (stage, since) = ready
            .map(|since| ("result_ready", since))
            .or_else(|| self.atomic_write.current())
            .or_else(|| {
                self.writer_entered
                    .get()
                    .map(|since| ("writer_wait", since))
            })
            .unwrap_or((
                if phase == ShutdownFlushPhase::WritingFinalSnapshot {
                    "prepare_snapshot"
                } else {
                    "phase_wait"
                },
                phase_since,
            ));
        ShutdownFlushSample {
            phase,
            stage,
            stage_age: now.saturating_duration_since(since),
            final_elapsed: (phase == ShutdownFlushPhase::WritingFinalSnapshot)
                .then(|| ready.unwrap_or(now).saturating_duration_since(phase_since)),
        }
    }
}
