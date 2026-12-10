use std::net::SocketAddr;

use async_trait::async_trait;
use garcon_base::errors::abort_error;
use garcon_contract::file_contracts::{
    CanonicalFileIdentity, DirectoryEntry, FileRevisionResponse, FileTreeResponse, SaveTextResponse,
};
use garcon_interface::{
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileEntry,
        ExecutionFileList, ExecutionFileListRequest, ExecutionFileRead, ExecutionFileSave,
        ExecutionFileTarget, ExecutionFilesService,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};

use super::*;

struct HeldTree(mpsc::UnboundedSender<CancellationToken>);

#[async_trait(?Send)]
impl ExecutionFilesService for HeldTree {
    async fn tree(
        &self,
        request: ExecutionDirectoryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileTreeResponse> {
        assert_eq!(request.directory_path, None);
        let signal = options.unwrap().signal.unwrap();
        self.0.send(signal.clone()).unwrap();
        signal.cancelled().await;
        Err(abort_error())
    }

    async fn browse(
        &self,
        _: ExecutionDirectoryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<ExecutionFileEntry>> {
        panic!("expected a tree read")
    }
    async fn list(
        &self,
        _: ExecutionFileListRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileList> {
        panic!("expected a tree read")
    }
    async fn identity(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<CanonicalFileIdentity> {
        panic!("expected a tree read")
    }
    async fn revision(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileRevisionResponse> {
        panic!("expected a tree read")
    }
    async fn read(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileRead> {
        panic!("expected a tree read")
    }
    async fn save(
        &self,
        _: ExecutionFileSave,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        panic!("expected a tree read")
    }
    async fn create_directory(
        &self,
        _: ExecutionDirectoryCreation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<DirectoryEntry> {
        panic!("expected a tree read")
    }
}

#[tokio::test]
async fn an_http_disconnect_cancels_a_tree_read_without_an_unhandled_route_error() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let (entered, mut calls) = mpsc::unbounded_channel();
            let local = Local::new(root.path().to_str().unwrap().into(), &Rc::new(Provider::default()))
                .with_files(Rc::new(HeldTree(entered)));
            let controller = Controller::start_with_test_local(config, Rc::new(local)).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let request = async || {
                let mut socket = TcpStream::connect(address).await.unwrap();
                socket.write_all(b"GET /fixture/api/v1/files/tree HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
                socket
            };
            timeout(WAIT, async {
                let socket = request().await;
                let signal = calls.recv().await.unwrap();
                assert!(!signal.is_cancelled());
                drop(socket);
                signal.cancelled().await;

                // With a live peer, the same cancellation path can expose its response.
                let mut socket = request().await;
                calls.recv().await.unwrap().cancel();
                let mut reply = String::new();
                socket.read_to_string(&mut reply).await.unwrap();
                assert_eq!(reply.split_ascii_whitespace().nth(1), Some("499"), "{reply}");
                assert!(reply.ends_with("\r\n\r\n"), "{reply}");
            }).await.unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}
