use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut hash = Sha256::new();
    for name in [
        "../../Cargo.toml",
        "../../Cargo.lock",
        "Cargo.toml",
        "build.rs",
        "src/lib.rs",
        "src/types.rs",
        "../garcon-contract/src/script/functions.rs",
        "../garcon-contract/src/script_library.rs",
        "../garcon-contract/src/script_library/body.rs",
        "../garcon-contract/src/script_library/declaration.rs",
        "../garcon-monty-worker/Cargo.toml",
        "../garcon-monty-worker/src/lib.rs",
        "../garcon-monty-worker/src/allocator.rs",
        "../garcon-monty-worker/src/value.rs",
        "../garcon-monty-worker/src/syntax.rs",
        "../garcon-monty-worker/src/common.py",
        "../garcon-monty-worker/src/async.py",
        "../garcon-monty-worker/src/workflow.py",
        "../garcon-eval-client/src/lib.rs",
        "../garcon-eval-client/src/unix.rs",
        "../garcon-eval-client/src/windows.rs",
    ] {
        println!("cargo:rerun-if-changed={name}");
        hash.update(name);
        if let Ok(content) = fs::read(name) {
            hash.update(content)
        }
    }
    let dir = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("Cargo build directory")?);
    fs::write(dir.join("abi"), hash.finalize())?;
    Ok(())
}
