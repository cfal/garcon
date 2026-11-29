//! Controller-only binary (ADR-023 and ADR-030).

use garcon_controller::server::{UnavailableLocalExecutor, run_native};

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // SAFETY: main has not started a runtime or any threads.
    unsafe { run_native(&args, std::rc::Rc::new(UnavailableLocalExecutor)) }
}
