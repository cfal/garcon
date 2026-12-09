//! The controller binary. Local runs in a managed `garcon-executor` child
//! (ADR-037) unless the controller starts without it (ADR-030).

use garcon_controller::server;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { server::install_runtime_environment() };
    server::run(startup)
}
