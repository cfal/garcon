use garcon_agent_codex::app_server::request_builders::write_attachments_to_temp_files;
use garcon_contract::agent_execution::{AgentAttachment, AgentAttachmentKind};
use tokio::fs;

#[tokio::test]
async fn materializes_videos_as_ordinary_files_and_removes_them_after_the_turn() {
    let materialized = write_attachments_to_temp_files(&[AgentAttachment {
        kind: AgentAttachmentKind::Image,
        name: Some("clip.mp4".to_owned()),
        mime_type: "video/mp4".to_owned(),
        data: "data:video/mp4;base64,dmlkZW8tYnl0ZXM=".to_owned(),
    }])
    .await
    .unwrap();
    assert!(materialized.image_paths.is_empty());
    let [path] = materialized.file_paths.as_slice() else {
        panic!("expected one ordinary file: {:?}", materialized.file_paths);
    };
    assert!(path.ends_with(".mp4"));
    assert_eq!(fs::read(path).await.unwrap(), b"video-bytes");

    materialized.cleanup.await;
    assert_eq!(
        fs::metadata(path).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}
