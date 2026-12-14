use std::io;

use garcon_js::path::native;
use tokio::{fs, io::AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::errors::{CliError, CliErrorPhase, CliExitCode, argument_error};

#[derive(Clone, Copy)]
pub struct DocumentOutput<'a> {
    pub output_path: &'a str,
    pub phase: CliErrorPhase,
    pub noun: &'a str,
    pub no_overwrite_hint: Option<&'a str>,
}

pub async fn refuse_existing_document_output(input: DocumentOutput<'_>) -> Result<(), CliError> {
    refuse_directory_output(input).await?;
    match file_access(input.output_path).await {
        Ok(()) => Err(already_exists(input)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(cannot_inspect(input, error)),
    }
}

pub async fn refuse_directory_output(input: DocumentOutput<'_>) -> Result<(), CliError> {
    match fs::metadata(input.output_path).await {
        Ok(metadata) if metadata.is_dir() => Err(argument_error(format!(
            "output is a directory; give a file path for the {}: {}",
            input.noun, input.output_path
        ))),
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(cannot_inspect(input, error)),
    }
}

fn cannot_inspect(input: DocumentOutput<'_>, error: io::Error) -> CliError {
    CliError::new(
        input.phase,
        format!(
            "cannot inspect {} output path: {}: {error}",
            input.noun, input.output_path
        ),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}

fn already_exists(input: DocumentOutput<'_>) -> CliError {
    argument_error(format!(
        "output already exists; {}: {}",
        input
            .no_overwrite_hint
            .unwrap_or("use --force to replace it"),
        input.output_path
    ))
}

async fn file_access(path: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            rustix::fs::access(path.as_str(), rustix::fs::Access::EXISTS).map_err(io::Error::from)
        })
        .await?
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).await.map(|_| ())
    }
}

pub async fn publish_atomic_document(
    input: DocumentOutput<'_>,
    document: &str,
    force: bool,
    temporary_suffix: &str,
    signal: Option<&CancellationToken>,
    random_uuid: impl FnOnce() -> Uuid,
) -> Result<(), CliError> {
    publish_atomic_bytes(
        input,
        document.as_bytes(),
        force,
        temporary_suffix,
        signal,
        random_uuid,
    )
    .await
}

pub async fn publish_atomic_bytes(
    input: DocumentOutput<'_>,
    content: &[u8],
    force: bool,
    temporary_suffix: &str,
    signal: Option<&CancellationToken>,
    random_uuid: impl FnOnce() -> Uuid,
) -> Result<(), CliError> {
    reserve_document(input, temporary_suffix, random_uuid)
        .await?
        .publish(content, force, signal)
        .await
}

pub(crate) struct ReservedDocument<'a> {
    input: DocumentOutput<'a>,
    file: fs::File,
    temporary_path: TemporaryPath,
}

struct TemporaryPath(String);

impl Drop for TemporaryPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) async fn reserve_document<'a>(
    input: DocumentOutput<'a>,
    temporary_suffix: &str,
    random_uuid: impl FnOnce() -> Uuid,
) -> Result<ReservedDocument<'a>, CliError> {
    let temporary_path = native::join(&[
        &native::dirname(input.output_path),
        &format!(
            ".{}.{temporary_suffix}-{}.tmp",
            native::basename(input.output_path),
            random_uuid()
        ),
    ]);
    let file = garcon_base::private_file::async_file_options()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .await
        .map_err(|error| write_failed(input, error))?;
    Ok(ReservedDocument {
        input,
        file,
        temporary_path: TemporaryPath(temporary_path),
    })
}

fn write_failed(input: DocumentOutput<'_>, error: io::Error) -> CliError {
    CliError::new(
        input.phase,
        format!(
            "failed to write {}: {}: {error}",
            input.noun, input.output_path
        ),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}

impl ReservedDocument<'_> {
    pub(crate) async fn publish(
        self,
        content: &[u8],
        force: bool,
        signal: Option<&CancellationToken>,
    ) -> Result<(), CliError> {
        let input = self.input;
        let temporary_path = &self.temporary_path.0;
        let failed = |error| write_failed(input, error);
        let mut file = self.file;
        file.write_all(content).await.map_err(failed)?;
        file.flush().await.map_err(failed)?;
        drop(file);
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(CliError::new(
                input.phase,
                "terminal interrupted",
                CliExitCode::Interrupted,
            ));
        }
        if force {
            fs::rename(temporary_path, input.output_path)
                .await
                .map_err(failed)
        } else {
            match fs::hard_link(temporary_path, input.output_path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(already_exists(input))
            }
            Err(error) if unsupported_link(&error) => Err(CliError::new(
                input.phase,
                format!(
                    "output filesystem does not support atomic no-overwrite publication; {}: {}",
                    input
                        .no_overwrite_hint
                        .unwrap_or("use --force or choose a different destination"),
                    input.output_path
                ),
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)),
            Err(error) => Err(failed(error)),
        }
        }
    }
}

fn unsupported_link(error: &io::Error) -> bool {
    #[cfg(unix)]
    if let Some(code) = error.raw_os_error() {
        use rustix::io::Errno;
        let errno = Errno::from_raw_os_error(code);
        return [
            Errno::PERM,
            Errno::NOTSUP,
            Errno::OPNOTSUPP,
            Errno::NOSYS,
            Errno::MLINK,
        ]
        .contains(&errno);
    }
    #[cfg(windows)]
    if error.raw_os_error() == Some(1142) {
        return true;
    }
    error.kind() == io::ErrorKind::Unsupported
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn reserves_and_publishes_an_owner_only_document() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("output.txt");
        let input = DocumentOutput {
            output_path: output.to_str().unwrap(),
            phase: CliErrorPhase::Export,
            noun: "document",
            no_overwrite_hint: None,
        };
        let reserved = reserve_document(input, "test", Uuid::nil).await.unwrap();
        let temporary = reserved.temporary_path.0.clone();
        let mode = fs::metadata(&temporary).await.unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "reserved file must be owner-only");

        reserved.publish(b"example", false, None).await.unwrap();
        let mode = fs::metadata(&output).await.unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read(&output).await.unwrap(), b"example");
        assert_eq!(
            fs::metadata(&temporary).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn distinguishes_unsupported_links_from_overwrite_and_ordinary_io_errors() {
        assert!(unsupported_link(&io::Error::from(
            io::ErrorKind::Unsupported
        )));
        assert!(!unsupported_link(&io::Error::from(
            io::ErrorKind::AlreadyExists
        )));
        assert!(!unsupported_link(&io::Error::from(io::ErrorKind::NotFound)));
        #[cfg(unix)]
        for error in [
            rustix::io::Errno::PERM,
            rustix::io::Errno::NOTSUP,
            rustix::io::Errno::NOSYS,
            rustix::io::Errno::MLINK,
        ] {
            assert!(unsupported_link(&error.into()));
        }
        #[cfg(windows)]
        assert!(unsupported_link(&io::Error::from_raw_os_error(1142)));
    }
}
