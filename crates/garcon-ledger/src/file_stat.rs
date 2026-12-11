use std::{fs, io, path::Path};

use garcon_base::{
    errors::{ErrorInput, has_node_error_code},
    private_file,
};

pub(crate) fn stat_size_if_exists(path: impl AsRef<Path>) -> io::Result<Option<u64>> {
    let path = path.as_ref();
    optional_stat(path, fs::metadata(path)).map(|metadata| metadata.map(|metadata| metadata.len()))
}

pub(crate) fn regular_file_size_if_exists(path: &Path) -> io::Result<Option<u64>> {
    optional_stat(path, fs::symlink_metadata(path))?
        .map(|metadata| {
            require_regular_file(&metadata)?;
            Ok(metadata.len())
        })
        .transpose()
}

pub(crate) fn require_regular_file(metadata: &fs::Metadata) -> io::Result<()> {
    if !private_file::is_regular_file(metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Transcript ledger path is not a regular file",
        ));
    }
    Ok(())
}

fn optional_stat(
    path: &Path,
    result: io::Result<fs::Metadata>,
) -> io::Result<Option<fs::Metadata>> {
    match result {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if has_node_error_code(ErrorInput::Error(&error), "ENOENT") => {
            check_non_directory_ancestor(path, &error)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
fn check_non_directory_ancestor(_path: &Path, _error: &io::Error) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn check_non_directory_ancestor(path: &Path, error: &io::Error) -> io::Result<()> {
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) {
        return Ok(());
    }
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        match fs::metadata(ancestor) {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "A ledger path component is not a directory",
                ));
            }
            Err(ancestor_error) if ancestor_error.kind() == io::ErrorKind::NotFound => continue,
            Err(ancestor_error) => return Err(ancestor_error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_missing_paths_from_non_directory_ancestors() {
        let root = tempfile::tempdir().unwrap();
        let existing_dir = root.path().join("chat");
        fs::create_dir(&existing_dir).unwrap();
        assert_eq!(
            stat_size_if_exists(existing_dir.join("ledger.sqlite")).unwrap(),
            None
        );
        assert_eq!(
            stat_size_if_exists(root.path().join("missing").join("ledger.sqlite")).unwrap(),
            None
        );

        let file_ancestor = root.path().join("blocked");
        fs::write(&file_ancestor, b"synthetic").unwrap();
        let child = file_ancestor.join("ledger.sqlite");
        assert_eq!(
            stat_size_if_exists(&child).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
    }
}
