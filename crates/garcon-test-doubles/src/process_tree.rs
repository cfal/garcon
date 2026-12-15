use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    time::timeout,
};

const ADDRESS: &str = "GARCON_TREE_PROBE_ADDRESS";
const LEAF: &str = "GARCON_TREE_PROBE_LEAF";

pub struct TreeProbe {
    listener: TcpListener,
    test: &'static str,
}

pub struct Descendant(TcpStream);

impl TreeProbe {
    pub async fn bind(test: &'static str) -> Option<Self> {
        if let Ok(address) = std::env::var(ADDRESS) {
            timeout(Duration::from_secs(60), async {
                let mut socket = TcpStream::connect(address).await.unwrap();
                if std::env::var_os(LEAF).is_some() {
                    socket.write_u8(1).await.unwrap();
                    let _ = socket.read_u8().await;
                    return;
                }
                socket.write_u8(0).await.unwrap();
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", test])
                    .env(LEAF, "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                if socket.read_u8().await.is_err() {
                    let _ = child.kill().await;
                } else {
                    assert!(child.try_wait().unwrap().is_none());
                }
            })
            .await
            .unwrap();
            return None;
        }
        Some(Self {
            listener: TcpListener::bind(("127.0.0.1", 0)).await.unwrap(),
            test,
        })
    }

    pub fn args(&self) -> Vec<String> {
        vec!["--exact".into(), self.test.into()]
    }

    pub fn environment(&self) -> [(String, String); 1] {
        [(
            ADDRESS.into(),
            self.listener.local_addr().unwrap().to_string(),
        )]
    }

    #[cfg(windows)]
    pub fn cli_environment(&self) -> [(String, String); 2] {
        let [address] = self.environment();
        [
            address,
            ("SystemRoot".into(), std::env::var("SystemRoot").unwrap()),
        ]
    }

    #[cfg(windows)]
    pub async fn observe_cli<T: std::fmt::Debug>(
        self,
        launch: impl std::future::Future<Output = T>,
    ) -> T {
        tokio::pin!(launch);
        let (mut leader, descendant) = tokio::select! {
            result = &mut launch => panic!("CLI returned before probe handshake: {result:?}"),
            handshake = timeout(Duration::from_secs(10), self.release_pair()) =>
                handshake.expect("CLI leader and leaf did not connect"),
        };
        let (result, ()) = tokio::join!(
            async {
                let result = launch.await;
                eprintln!("CLI returned after leader release");
                result
            },
            async {
                let closed = timeout(Duration::from_secs(5), leader.read_u8())
                    .await
                    .expect("CLI leader kept its socket open after release");
                assert_closed(closed);
                eprintln!("CLI leader disconnected");
                descendant.assert_swept().await;
            }
        );
        result
    }

    pub async fn release_leader(self) -> Descendant {
        self.release_pair().await.1
    }

    async fn release_pair(self) -> (TcpStream, Descendant) {
        let (mut leader, child) = self.connected_pair().await;
        leader.write_u8(1).await.unwrap();
        (leader, child)
    }

    pub async fn connected_pair(self) -> (TcpStream, Descendant) {
        let (mut leader, _) = self.listener.accept().await.unwrap();
        assert_eq!(leader.read_u8().await.unwrap(), 0);
        let (mut child, _) = self.listener.accept().await.unwrap();
        assert_eq!(child.read_u8().await.unwrap(), 1);
        (leader, Descendant(child))
    }
}

impl Descendant {
    pub async fn assert_swept(mut self) {
        let result = timeout(Duration::from_secs(5), self.0.read_u8())
            .await
            .expect("descendant survived leader exit");
        assert_closed(result);
    }
}

fn assert_closed(result: io::Result<u8>) {
    assert!(
        matches!(result, Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted))
    );
}
