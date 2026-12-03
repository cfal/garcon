//! Event-driven, loopback-only rendezvous for the native owner integration tests.

use std::{cell::Cell, net::SocketAddr, rc::Rc, time::Duration};

use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
};

use super::{AddChatRowRequest, ChatIncarnation, ChatSlot, SettlementMeta};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Event {
    pub(super) chat_id: String,
    request_id: String,
    message_id: String,
    view_id: String,
    incarnation: u64,
    slot: Option<u64>,
}

impl Event {
    pub(super) fn offered(input: &AddChatRowRequest, incarnation: ChatIncarnation) -> Self {
        Self {
            chat_id: input.chat_id.to_string(),
            request_id: input.client_request_id.clone(),
            message_id: input.client_message_id.clone(),
            view_id: input.transcript_view_id.clone(),
            incarnation: incarnation.0,
            slot: None,
        }
    }

    pub(super) fn admitted(
        slot: &ChatSlot,
        meta: &SettlementMeta,
        input: &AddChatRowRequest,
    ) -> Self {
        Self {
            chat_id: input.chat_id.to_string(),
            request_id: meta.operation_id.clone(),
            message_id: input.client_message_id.clone(),
            view_id: meta.expected_view.clone(),
            incarnation: meta.incarnation.0,
            slot: Some(slot.id.0),
        }
    }
}

fn address() -> Option<SocketAddr> {
    let value = std::env::var("GARCON_RS_TEST_ROW_OWNER").ok()?;
    let address: SocketAddr = value.parse().expect("row owner test gate address");
    assert!(
        address.ip().is_loopback(),
        "row owner test gate must be on loopback"
    );
    Some(address)
}

pub(super) fn enabled() -> bool {
    address().is_some()
}

async fn exchange(address: SocketAddr, phase: &'static str, event: &impl Serialize) -> u8 {
    let data = serde_json::to_vec(&(phase, event)).expect("serialize row owner test gate event");
    let result = tokio::time::timeout(Duration::from_secs(45), async {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(&data).await?;
        stream.write_all(b"\n").await?;
        stream.read_u8().await
    })
    .await;
    result
        .unwrap_or_else(|_| panic!("Timed out at row owner test gate {phase}"))
        .unwrap_or_else(|error| panic!("Row owner test gate {phase} failed: {error}"))
}

pub(super) async fn gate(phase: &'static str, event: &Event) -> u8 {
    match address() {
        Some(address) => exchange(address, phase, event).await,
        None => b'.',
    }
}

pub(super) fn mark(phase: &'static str, event: Event) {
    if let Some(address) = address() {
        tokio::task::spawn_local(async move { exchange(address, phase, &event).await });
    }
}

pub(crate) fn workflow_lock_wait(keys: &[String]) {
    if let Some(address) = address() {
        let keys = keys.to_vec();
        tokio::task::spawn_local(
            async move { exchange(address, "workflow-lock-wait", &keys).await },
        );
    }
}

pub(crate) async fn workflow_lock_acquired(keys: &[String]) {
    if let Some(address) = address() {
        exchange(address, "workflow-lock-acquired", &keys).await;
    }
}

pub(super) fn mark_sealed() {
    if let Some(address) = address() {
        tokio::task::spawn_local(async move {
            exchange(address, "supervisor-sealed", &Vec::<String>::new()).await
        });
    }
}

pub(crate) fn workflow_wait_observation(keys: &[String]) -> Option<(Vec<String>, Rc<Cell<bool>>)> {
    enabled().then(|| (keys.to_vec(), Rc::default()))
}

pub(super) async fn hold_workflow_lock(lock: Rc<garcon_base::KeyedLock>, event: Event) {
    let key = format!("chat:{}", event.chat_id);
    let (entered, wait) = oneshot::channel();
    tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &key,
            || async move {
                let _ = entered.send(());
                gate("foreign-lock", &event).await;
            },
            None,
        )
        .await
        .expect("test workflow lock");
    });
    wait.await.expect("test workflow lock acquired");
}
