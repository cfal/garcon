fn main() -> std::process::ExitCode {
    garcon_monty_worker::dispatch();
    std::process::ExitCode::FAILURE
}
