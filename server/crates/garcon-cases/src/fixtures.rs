use std::{
    fs::{Permissions, set_permissions},
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

/// Writes the executable in a child so sibling tests cannot inherit its write descriptor.
pub fn write_executable(path: &Path, bytes: impl AsRef<[u8]>, mode: u32) -> io::Result<()> {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "exec /bin/cat > \"$1\"", "write-executable"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let written = writer
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Fixture writer has no stdin pipe"))
        .and_then(|mut pipe| pipe.write_all(bytes.as_ref()));
    let status = writer.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "Fixture writer exited with {status}"
        )));
    }
    set_permissions(path, Permissions::from_mode(mode))
}
