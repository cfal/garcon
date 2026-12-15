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

    pub async fn release_leader(self) -> Descendant {
        let (mut leader, _) = self.listener.accept().await.unwrap();
        assert_eq!(leader.read_u8().await.unwrap(), 0);
        let (mut child, _) = self.listener.accept().await.unwrap();
        assert_eq!(child.read_u8().await.unwrap(), 1);
        leader.write_u8(1).await.unwrap();
        Descendant(child)
    }
}

impl Descendant {
    pub async fn assert_swept(mut self) {
        let result = timeout(Duration::from_secs(5), self.0.read_u8())
            .await
            .expect("descendant survived leader exit");
        assert!(
            matches!(result, Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted))
        );
    }
}
