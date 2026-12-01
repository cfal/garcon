//! The Garcon controller with an in-process Local executor, or a standalone worker.

mod native_controller;

use std::process::ExitCode;

fn main() -> ExitCode {
    garcon_controller::server::install_panic_hook();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("executor") {
        // SAFETY: no runtime or threads have started.
        let startup = unsafe { garcon_executor::cli::install_runtime_environment(args.collect()) };
        return garcon_executor::cli::run(startup);
    }
    // SAFETY: no runtime or threads have started.
    let startup = unsafe { garcon_controller::server::install_runtime_environment() };
    native_controller::run(startup)
}
