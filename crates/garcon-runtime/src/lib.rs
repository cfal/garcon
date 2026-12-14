use std::ffi::OsString;
use std::rc::Rc;

pub mod agents;
#[cfg(unix)]
pub mod browser;
mod cancellation;
mod command_spawn;
mod diagnostics;
pub mod fault_points;
pub mod files;
pub mod gh;
pub mod git;
pub mod projects;
pub mod providers;
pub mod scripts;
pub mod terminals;

pub type ChildEnvironment = Rc<[(OsString, OsString)]>;
