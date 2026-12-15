fn main() -> std::process::ExitCode {
    garcon_monty_worker::dispatch();
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { garcon_controller::server::install_runtime_environment() };
    garcon_controller::server::run(startup)
}
