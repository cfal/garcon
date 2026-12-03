//! Controller tests' hold on Telegram's replies.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use async_trait::async_trait;
use tokio::{sync::oneshot, time::Instant};

use super::{NEXT_TRANSPORT, Reply, Result, Transport, Value};

type Held = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
struct Scripted {
    answers: HashMap<&'static str, Value>,
    holds: HashMap<&'static str, VecDeque<Held>>,
    answered: HashMap<&'static str, usize>,
    dropped: HashMap<&'static str, usize>,
}

/// Answers every Telegram method with the `result` it was given, and holds the
/// requests a test asks it to hold until they are released or dropped.
#[derive(Default)]
pub(crate) struct TelegramScript(Rc<RefCell<Scripted>>);

impl TelegramScript {
    pub(crate) fn answer(&self, method: &'static str, result: Value) {
        self.0.borrow_mut().answers.insert(method, result);
    }

    /// Holds the next request of `method` once it arrives.
    pub(crate) fn hold(&self, method: &'static str) -> TelegramHold {
        let (arrived, reached) = oneshot::channel();
        let (release, released) = oneshot::channel();
        self.0
            .borrow_mut()
            .holds
            .entry(method)
            .or_default()
            .push_back((arrived, released));
        TelegramHold {
            reached,
            release: Some(release),
        }
    }

    pub(crate) fn answered(&self, method: &'static str) -> usize {
        self.0.borrow().answered.get(method).copied().unwrap_or(0)
    }

    /// Counts the held requests that were dropped before their release.
    pub(crate) fn dropped(&self, method: &'static str) -> usize {
        self.0.borrow().dropped.get(method).copied().unwrap_or(0)
    }
}

pub(crate) struct TelegramHold {
    /// Resolves once the held request has arrived.
    pub(crate) reached: oneshot::Receiver<()>,
    release: Option<oneshot::Sender<()>>,
}

impl TelegramHold {
    pub(crate) fn release(mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

/// Gives the next notifier this script, so a controller built afterwards answers to it.
pub(crate) fn install(script: Rc<TelegramScript>) {
    NEXT_TRANSPORT.with_borrow_mut(|next| *next = Some(script));
}

fn method_of(url: &str) -> &'static str {
    match url.rsplit('/').next() {
        Some("getMe") => "getMe",
        Some("getUpdates") => "getUpdates",
        Some("sendMessage") => "sendMessage",
        other => panic!("unexpected Telegram request {other:?}"),
    }
}

// Counts a request only when its reply never arrived, which is a dropped hold.
struct WhileHeld {
    script: Rc<RefCell<Scripted>>,
    method: &'static str,
    answered: bool,
}

impl Drop for WhileHeld {
    fn drop(&mut self) {
        if !self.answered {
            *self
                .script
                .borrow_mut()
                .dropped
                .entry(self.method)
                .or_default() += 1;
        }
    }
}

#[async_trait(?Send)]
impl Transport for TelegramScript {
    async fn post(&self, url: String, _body: Vec<u8>, _deadline: Option<Instant>) -> Result<Reply> {
        let method = method_of(&url);
        let held = self
            .0
            .borrow_mut()
            .holds
            .get_mut(method)
            .and_then(VecDeque::pop_front);
        if let Some((arrived, released)) = held {
            let _ = arrived.send(());
            let mut while_held = WhileHeld {
                script: Rc::clone(&self.0),
                method,
                answered: false,
            };
            let _ = released.await;
            while_held.answered = true;
        }
        *self.0.borrow_mut().answered.entry(method).or_default() += 1;
        let answer = self
            .0
            .borrow()
            .answers
            .get(method)
            .cloned()
            .unwrap_or(Value::Null);
        Ok(Reply {
            status: 200,
            body: Box::pin(async move { Ok(format!(r#"{{"ok":true,"result":{answer}}}"#)) }),
        })
    }
}
