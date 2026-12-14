use garcon_controller::server;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> std::process::ExitCode {
    // SAFETY: main has not started a runtime or any threads.
    let startup = unsafe { server::install_runtime_environment() };
    server::run(startup)
}
