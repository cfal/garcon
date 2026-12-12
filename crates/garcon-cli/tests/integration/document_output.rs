use garcon_cli::{
    errors::{CliErrorPhase, CliExitCode},
    output::atomic_document::{
        DocumentOutput, publish_atomic_bytes, publish_atomic_document,
        refuse_existing_document_output,
    },
};
use tokio::fs;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn output(path: &str) -> DocumentOutput<'_> {
    DocumentOutput {
        output_path: path,
        phase: CliErrorPhase::Export,
        noun: "transcript",
        no_overwrite_hint: None,
    }
}

#[tokio::test]
async fn publishes_a_private_document_and_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.md");
    let target = output(path.to_str().unwrap());
    refuse_existing_document_output(target).await.unwrap();
    publish_atomic_document(
        target,
        "Synthetic\n\n",
        false,
        "garcon-export",
        None,
        Uuid::nil,
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&path).await.unwrap(), b"Synthetic\n\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).await.unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(
        !dir.path()
            .join(format!(".transcript.md.garcon-export-{}.tmp", Uuid::nil()))
            .exists()
    );
}

#[tokio::test]
async fn publishes_binary_content_unchanged_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.png");
    let target = output(path.to_str().unwrap());
    let content = b"\x89PNG\r\n\x1a\n\x00\xff\xfe";
    publish_atomic_bytes(target, content, false, "garcon-screenshot", None, Uuid::nil)
        .await
        .unwrap();
    assert_eq!(fs::read(&path).await.unwrap(), content);
    let refused = publish_atomic_bytes(
        target,
        b"other",
        false,
        "garcon-screenshot",
        None,
        Uuid::nil,
    )
    .await
    .unwrap_err();
    assert_eq!(refused.exit_code, CliExitCode::InvalidArguments);
    assert_eq!(fs::read(&path).await.unwrap(), content);
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}

#[tokio::test]
async fn a_destination_created_after_preflight_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.md");
    let target = output(path.to_str().unwrap());
    refuse_existing_document_output(target).await.unwrap();
    fs::write(&path, "Other writer").await.unwrap();
    let refused =
        publish_atomic_document(target, "Synthetic", false, "garcon-export", None, Uuid::nil)
            .await
            .unwrap_err();
    assert_eq!(refused.exit_code, CliExitCode::InvalidArguments);
    assert_eq!(fs::read(&path).await.unwrap(), b"Other writer");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    publish_atomic_document(
        target,
        "Explicit replacement",
        true,
        "garcon-export",
        None,
        Uuid::nil,
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&path).await.unwrap(), b"Explicit replacement");
}

#[tokio::test]
async fn removes_the_sibling_temporary_file_after_cancel_and_failed_publication() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.md");
    let target = output(path.to_str().unwrap());
    let signal = CancellationToken::new();
    signal.cancel();
    let interrupted = publish_atomic_document(
        target,
        "Synthetic",
        true,
        "garcon-export",
        Some(&signal),
        Uuid::nil,
    )
    .await
    .unwrap_err();
    assert_eq!(interrupted.exit_code, CliExitCode::Interrupted);
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);

    fs::create_dir(&path).await.unwrap();
    let error =
        publish_atomic_document(target, "Synthetic", true, "garcon-export", None, Uuid::nil)
            .await
            .unwrap_err();
    assert_eq!(error.exit_code, CliExitCode::ConnectionFailure);
    assert!(path.is_dir());
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}
