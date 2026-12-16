use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some("dist".as_ref()) {
        eprintln!("Usage: cargo xtask dist [glibc|musl] [--executor-only]");
        eprintln!("       cargo xtask dist aarch64-musl --executor-only (native aarch64)");
        eprintln!("       cargo xtask dist windows-x64");
        return ExitCode::FAILURE;
    }

    let args: Vec<_> = args.collect();
    let (bash, script) = if args.first().is_some_and(|target| target == "windows-x64") {
        let bash = env::var_os("GARCON_XTASK_BASH")
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Git/bin/bash.exe"))
            });
        let Some(bash) = bash.filter(|path| path.is_absolute()) else {
            eprintln!("Set GARCON_XTASK_BASH to the absolute path of Git Bash");
            return ExitCode::FAILURE;
        };
        (bash, "scripts/build-windows.sh")
    } else {
        (PathBuf::from("bash"), "scripts/build-linux.sh")
    };
    match Command::new(bash)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg(script)
        .args(args)
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Could not start distribution packaging: {error}");
            ExitCode::FAILURE
        }
    }
}
