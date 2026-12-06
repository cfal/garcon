//! Explicit stacks for native server runtimes and their worker threads.

use std::{
    io::{self, Write},
    process::ExitCode,
    thread,
};

use crate::timer_resolution::HighResolutionTimerGuard;

/// Preserves the ordinary Linux runtime margin on every host. The deepest
/// bounded JSON walk measured about 3 MiB in release, and 2 MiB overflows
/// some debug walks. This is stack address space, not pre-faulted memory.
pub const SERVER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Joins the server thread from main. Process-wide setup, including environment
/// changes and the panic hook, stays with the caller before spawning.
pub fn run_on_server_thread(
    name: &str,
    run: impl FnOnce() -> ExitCode + Send + 'static,
) -> ExitCode {
    let _timer_resolution = HighResolutionTimerGuard::acquire();
    match thread::Builder::new()
        .name(name.to_owned())
        .stack_size(SERVER_STACK_BYTES)
        .spawn(run)
    {
        // A panic on main exits with 101. Joining must not log the same panic again.
        Ok(server) => server.join().unwrap_or(ExitCode::from(101)),
        Err(error) => {
            let _ = writeln!(
                io::stderr().lock(),
                "{name}: cannot start runtime thread: {error}"
            );
            ExitCode::FAILURE
        }
    }
}

pub fn build_server_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_stack_size(SERVER_STACK_BYTES)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::{ErrorInput, js_string};
    use garcon_js::json::{MAX_JSON_DEPTH, drop_value, from_str};

    #[test]
    fn walks_deepest_json_on_the_runtime_and_blocking_stacks() {
        fn walk() {
            let document = "[".repeat(MAX_JSON_DEPTH) + "0" + &"]".repeat(MAX_JSON_DEPTH);
            let value = from_str(&document).unwrap();
            assert_eq!(js_string(ErrorInput::Json(&value)), "0");
            drop_value(value);
        }

        let status = run_on_server_thread("stack-depth-test", || {
            let runtime = build_server_runtime().unwrap();
            tokio::task::LocalSet::new().block_on(&runtime, async {
                walk();
                tokio::task::spawn_blocking(walk).await.unwrap();
            });
            ExitCode::SUCCESS
        });
        assert_eq!(status, ExitCode::SUCCESS);
    }

    #[test]
    fn propagates_the_role_exit_code_and_maps_an_uncontained_panic() {
        assert_eq!(
            run_on_server_thread("exit-code-test", || ExitCode::from(7)),
            ExitCode::from(7)
        );
        assert_eq!(
            run_on_server_thread("exit-code-test", || panic!("synthetic runtime panic")),
            ExitCode::from(101)
        );
    }
}
