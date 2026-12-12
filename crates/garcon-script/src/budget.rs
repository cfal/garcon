use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mlua::debug::DebugEvent;
use mlua::{HookTriggers, Lua, Value as LuaValue, VmState};

use crate::sandbox::root_error;

const HOOK_INTERVAL: u32 = 1_000;
const MEMORY_ERROR_MESSAGE: &str = "not enough memory";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Termination {
    Instructions,
    Memory,
    Depth,
    Deadline,
    Cancelled,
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

#[derive(Clone, Copy)]
pub struct VmLimits {
    pub max_instructions: u64,
    pub max_memory_bytes: usize,
    pub max_call_depth: usize,
    pub wall_clock: Duration,
}

pub struct Budget {
    limits: VmLimits,
    subject: &'static str,
    interrupt: Interrupt,
    deadline: Instant,
    instructions: Cell<u64>,
    termination: Cell<Option<Termination>>,
}

impl Budget {
    pub fn new(limits: VmLimits, interrupt: &Interrupt, subject: &'static str) -> Rc<Self> {
        Rc::new(Self {
            deadline: Instant::now() + limits.wall_clock,
            limits,
            subject,
            interrupt: interrupt.clone(),
            instructions: Cell::new(0),
            termination: Cell::new(None),
        })
    }

    pub fn attach(self: &Rc<Self>, lua: &Lua) -> mlua::Result<()> {
        self.install(
            lua,
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
        )
    }

    pub(crate) fn attach_script(self: &Rc<Self>, lua: &Lua) -> mlua::Result<()> {
        self.install(
            lua,
            HookTriggers::new()
                .every_nth_instruction(HOOK_INTERVAL)
                .on_calls(),
        )
    }

    fn install(self: &Rc<Self>, lua: &Lua, triggers: HookTriggers) -> mlua::Result<()> {
        let budget = Rc::clone(self);
        lua.set_global_hook(triggers, move |lua, event| {
            let cost = if event.event() == DebugEvent::Count {
                HOOK_INTERVAL
            } else {
                0
            };
            budget.tick(lua, u64::from(cost))?;
            Ok(VmState::Continue)
        })?;
        lua.set_memory_limit(
            lua.used_memory()
                .saturating_add(self.limits.max_memory_bytes),
        )?;
        Ok(())
    }

    pub fn termination(&self) -> Option<Termination> {
        self.termination.get()
    }

    pub fn check_between_steps(&self) -> Result<(), Termination> {
        if let Some(termination) = self.termination.get() {
            return Err(termination);
        }
        let termination = if self.interrupt.is_cancelled() {
            Termination::Cancelled
        } else if Instant::now() >= self.deadline {
            Termination::Deadline
        } else {
            return Ok(());
        };
        self.termination.set(Some(termination));
        Err(termination)
    }

    pub fn tick(&self, lua: &Lua, cost: u64) -> mlua::Result<()> {
        if let Some(termination) = self.termination.get() {
            return Err(self.error(termination));
        }
        let spent = self.instructions.get().saturating_add(cost);
        self.instructions.set(spent);
        let termination = if self.interrupt.is_cancelled() {
            Termination::Cancelled
        } else if spent > self.limits.max_instructions {
            Termination::Instructions
        } else if Instant::now() >= self.deadline {
            Termination::Deadline
        } else if lua
            .inspect_stack(self.limits.max_call_depth, |_| ())
            .is_some()
        {
            Termination::Depth
        } else {
            return Ok(());
        };
        self.termination.set(Some(termination));
        Err(self.error(termination))
    }

    pub(crate) fn catches(&self, error: &LuaValue) -> bool {
        if self.termination.get().is_some() {
            return true;
        }
        let memory = match error {
            LuaValue::String(text) => text.as_bytes().as_ref() == MEMORY_ERROR_MESSAGE.as_bytes(),
            LuaValue::Error(error) => matches!(root_error(error), mlua::Error::MemoryError(_)),
            _ => false,
        };
        if memory {
            self.termination.set(Some(Termination::Memory));
        }
        memory
    }

    pub fn error(&self, termination: Termination) -> mlua::Error {
        let message = match termination {
            Termination::Instructions => "exceeded its instruction budget",
            Termination::Memory => "exceeded its memory budget",
            Termination::Depth => "exceeded its call depth budget",
            Termination::Deadline => "exceeded its evaluation time budget",
            Termination::Cancelled => "the evaluation was cancelled",
        };
        match termination {
            Termination::Cancelled => mlua::Error::runtime(message),
            _ => mlua::Error::runtime(format!("the {} {message}", self.subject)),
        }
    }
}
