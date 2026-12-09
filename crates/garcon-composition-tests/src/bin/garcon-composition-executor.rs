//! `garcon-executor` built with the composition tests' fault hooks; the
//! controller under test runs it as its managed Local worker.

fn main() -> std::process::ExitCode {
    let args = std::env::args().skip(1).collect();
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { garcon_executor::cli::install_runtime_environment(args) };
    garcon_executor::cli::run(startup)
}
