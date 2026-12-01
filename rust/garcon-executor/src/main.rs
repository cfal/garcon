//! Controller-free executor binary (ADR-022). Startup lives in the library.

fn main() -> std::process::ExitCode {
    garcon_base::panic_containment::install_panic_hook();
    let args = std::env::args().skip(1).collect();
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { garcon_executor::cli::install_runtime_environment(args) };
    garcon_executor::cli::run(startup)
}
