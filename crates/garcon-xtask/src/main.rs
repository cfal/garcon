use std::env;
use std::path::Path;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some("dist".as_ref()) {
        eprintln!("Usage: cargo xtask dist [glibc|musl] [--executor-only]");
        return ExitCode::FAILURE;
    }

    match Command::new("bash")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("scripts/build-linux.sh")
        .args(args)
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Could not start Linux packaging: {error}");
            ExitCode::FAILURE
        }
    }
}
