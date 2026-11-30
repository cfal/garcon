use std::{net::SocketAddr, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};

use super::start_with_chats;

#[tokio::test]
async fn names_a_served_route_in_the_controller_activity_tracker() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, _, controller) = start_with_chats(&[]).await;
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let challenge = "A".repeat(43);
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket
                .write_all(
                    format!(
                        "GET /fixture/api/v1/runtime?challenge={challenge} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut reply = String::new();
            tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut reply))
                .await
                .unwrap()
                .unwrap();
            assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");

            // The label carries the route's path without the mount, as the original's does.
            let activities = controller
                .chats()
                .activities
                .activities_during(0.0);
            assert!(
                activities.contains(&"GET /api/v1/runtime".to_owned()),
                "{activities:?}"
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}
