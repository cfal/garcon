//! Controller-only binary (ADR-023 and ADR-030).

use garcon_controller::server;

fn main() -> std::process::ExitCode {
    server::install_panic_hook();
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { server::install_runtime_environment() };
    server::run_on_server_thread("garcon-controller", move || {
        server::run_native(startup, std::rc::Rc::new(server::UnavailableLocalExecutor))
    })
}
