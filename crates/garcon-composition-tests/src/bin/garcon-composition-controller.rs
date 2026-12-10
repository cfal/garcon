//! `garcon-controller` built with the composition tests' fault hooks.

fn main() -> std::process::ExitCode {
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { garcon_controller::server::install_runtime_environment() };
    garcon_controller::server::run(startup)
}
