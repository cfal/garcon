#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use garcon_agents_common::shared::attachment_files::materialize_attachment_files;
use garcon_agents_common::shared::attachments::AttachmentInput;

#[tokio::test]
async fn attachment_directory_is_private_as_in_bun() {
    let attachments = [AttachmentInput {
        data: "data:text/plain;base64,Ynl0ZXM=",
        name: Some("fixture.txt"),
        mime_type: None,
    }];
    let materialized = materialize_attachment_files("garcon-attachment-mode-test", &attachments)
        .await
        .unwrap();
    let directory = Path::new(&materialized.files[0].path).parent().unwrap();
    let actual = tokio::fs::metadata(directory)
        .await
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    materialized.cleanup().await;

    assert_eq!(actual, 0o700, "directory mode: {actual:04o}");
}
