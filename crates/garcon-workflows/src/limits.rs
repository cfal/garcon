use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use garcon_contract::workflows::{WORKFLOW_MAX_BUNDLE_BYTES, WORKFLOW_MAX_BUNDLE_FILES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_operations: u32,
    pub max_instructions: u64,
    pub max_memory_bytes: usize,
    pub max_call_depth: usize,
    pub max_branches: usize,
    pub max_signal_items: usize,
    pub max_value_bytes: usize,
    pub max_trace_bytes: usize,
    pub max_program_bytes: usize,
    pub max_source_bytes: usize,
    pub max_source_files: usize,
    pub max_fixtures: usize,
    pub wall_clock: Duration,
}

impl Limits {
    pub const SERVER: Limits = Limits {
        max_operations: 1_000,
        max_instructions: 100_000_000,
        max_memory_bytes: 64 << 20,
        max_call_depth: 512,
        max_branches: 1_000,
        max_signal_items: 1_000,
        max_value_bytes: 256 << 10,
        max_trace_bytes: 2 << 20,
        max_program_bytes: 1 << 20,
        max_source_bytes: WORKFLOW_MAX_BUNDLE_BYTES,
        max_source_files: WORKFLOW_MAX_BUNDLE_FILES,
        max_fixtures: 4_000,
        wall_clock: Duration::from_secs(10),
    };

    pub fn with_max_operations(max_operations: u32) -> Limits {
        Limits {
            max_operations,
            ..Limits::SERVER
        }
        .clamped()
    }

    pub fn clamped(&self) -> Limits {
        let caps = &Limits::SERVER;
        Limits {
            max_operations: self.max_operations.min(caps.max_operations),
            max_instructions: self.max_instructions.min(caps.max_instructions),
            max_memory_bytes: self.max_memory_bytes.min(caps.max_memory_bytes),
            max_call_depth: self.max_call_depth.min(caps.max_call_depth),
            max_branches: self.max_branches.min(caps.max_branches),
            max_signal_items: self.max_signal_items.min(caps.max_signal_items),
            max_value_bytes: self.max_value_bytes.min(caps.max_value_bytes),
            max_trace_bytes: self.max_trace_bytes.min(caps.max_trace_bytes),
            max_program_bytes: self.max_program_bytes.min(caps.max_program_bytes),
            max_source_bytes: self.max_source_bytes.min(caps.max_source_bytes),
            max_source_files: self.max_source_files.min(caps.max_source_files),
            max_fixtures: self.max_fixtures.min(caps.max_fixtures),
            wall_clock: self.wall_clock.min(caps.wall_clock),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    pub fn new() -> Interrupt {
        Interrupt::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
