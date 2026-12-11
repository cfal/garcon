use std::{error::Error, fs, io};

use garcon_base::{
    errors::{ErrorInput, has_node_error_code},
    private_file::{self, OwnerOnly},
};
use garcon_js::path::native;

pub fn ensure_ledger_root_directory(root_directory: &str) -> io::Result<String> {
    private_file::directory_builder()
        .recursive(true)
        .create(root_directory)?;
    realpath(root_directory)
}

pub(crate) fn ensure_ledger_chat_directory(
    root_directory: &str,
    chat_id: &str,
) -> Result<String, Box<dyn Error>> {
    if ensure_ledger_root_directory(root_directory)? != root_directory {
        return Err(
            io::Error::other(format!("Transcript ledger root changed: {root_directory}")).into(),
        );
    }
    let directory = native::join(&[root_directory, chat_id]);
    if let Err(error) = private_file::directory_builder().create(&directory)
        && !has_node_error_code(ErrorInput::Error(&error), "EEXIST")
    {
        return Err(error.into());
    }
    let stats = fs::symlink_metadata(&directory)?;
    if !stats.is_dir() || stats.is_symlink() {
        return Err(io::Error::other(format!(
            "Transcript ledger path is not a directory: {directory}"
        ))
        .into());
    }
    let canonical = realpath(&directory)?;
    if native::dirname(&canonical) != root_directory {
        return Err(io::Error::other(format!(
            "Transcript ledger path escapes its root: {directory}"
        ))
        .into());
    }
    OwnerOnly::Directory.restrict(&canonical)?;
    Ok(canonical)
}

fn realpath(path: &str) -> io::Result<String> {
    Ok(without_verbatim_prefix(&fs::canonicalize(path)?))
}

pub(crate) fn without_verbatim_prefix(canonical: &std::path::Path) -> String {
    let canonical = canonical.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = canonical.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(disk) = canonical
            .strip_prefix(r"\\?\")
            .filter(|tail| tail.as_bytes().get(1) == Some(&b':'))
        {
            return disk.into();
        }
    }
    canonical.into_owned()
}
