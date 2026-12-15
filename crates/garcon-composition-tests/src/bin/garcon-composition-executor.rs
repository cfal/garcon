fn main() -> std::process::ExitCode {
    garcon_monty_worker::dispatch();
    let args = std::env::args().skip(1).collect();
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { garcon_executor::cli::install_runtime_environment(args) };
    garcon_executor::cli::run(startup)
}
