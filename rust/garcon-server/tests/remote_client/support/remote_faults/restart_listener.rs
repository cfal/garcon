use std::{cell::Cell, net::SocketAddr, rc::Rc};

use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use url::Url;

/// Keeps the dial address reserved while the real Noise listener is replaced.
pub(super) struct RestartListener {
    target: Rc<Cell<Option<SocketAddr>>>,
    task: JoinHandle<()>,
}

struct HeldTarget<'a> {
    target: &'a Cell<Option<SocketAddr>>,
    original: SocketAddr,
}

impl Drop for HeldTarget<'_> {
    fn drop(&mut self) {
        self.target.set(Some(self.original));
    }
}

impl RestartListener {
    pub(super) async fn start(address: &str) -> (String, Self) {
        let listener = TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = Rc::new(Cell::new(Some(socket_address(address))));
        let task = tokio::task::spawn_local({
            let target = target.clone();
            async move {
                let mut tunnels = JoinSet::new();
                loop {
                    tokio::select! {
                        next = listener.accept() => {
                            let (mut downstream, _) = next.unwrap();
                            if let Some(target) = target.get() {
                                tunnels.spawn_local(async move {
                                    if let Ok(mut upstream) = TcpStream::connect(target).await {
                                        let _ = downstream.set_nodelay(true);
                                        let _ = upstream.set_nodelay(true);
                                        let _ = copy_bidirectional(&mut downstream, &mut upstream).await;
                                    }
                                });
                            }
                        }
                        _ = tunnels.join_next(), if !tunnels.is_empty() => {}
                    }
                }
            }
        });
        (
            format!("ws://127.0.0.1:{port}/executor"),
            Self { target, task },
        )
    }

    pub(super) fn pause(&self) {
        self.target.set(None);
    }

    pub(super) fn hold(&self) -> impl Drop + '_ {
        HeldTarget {
            target: &self.target,
            original: self.target.take().expect("a live relay target to hold"),
        }
    }

    pub(super) fn point_at(&self, address: &str) {
        self.target.set(Some(socket_address(address)));
    }
}

impl Drop for RestartListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn socket_address(address: &str) -> SocketAddr {
    Url::parse(address).unwrap().socket_addrs(|| None).unwrap()[0]
}
