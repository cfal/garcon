//! The Garcon controller with an in-process Local executor, or a standalone worker.

mod combined_server;

use std::process::ExitCode;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
    combined_server::run(startup)
}
