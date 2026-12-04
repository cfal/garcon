//! Controller-only binary (ADR-023 and ADR-030).

use garcon_controller::server;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { server::install_runtime_environment() };
    server::run_controller_only(startup)
}
