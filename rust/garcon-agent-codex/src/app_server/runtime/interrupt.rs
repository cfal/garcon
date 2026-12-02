use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_base::panic_containment::{contain_future, contain_sync, defer, test_fault};
use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;

use crate::app_server::client::CodexAppServerClient;

type Acknowledgement = Shared<LocalBoxFuture<'static, bool>>;

const INTERRUPT_SITE: &str = "codex.interrupt.attempt";

#[derive(Default)]
pub struct CodexInterrupt {
    next_generation: Cell<u64>,
    attempt: RefCell<Option<(u64, Acknowledgement)>>,
}

impl CodexInterrupt {
    pub fn current(&self) -> Option<impl Future<Output = bool> + use<>> {
        self.attempt
            .borrow()
            .as_ref()
            .map(|(_, acknowledgement)| acknowledgement.clone())
    }

    pub fn clear(&self) {
        self.attempt.borrow_mut().take();
    }

    pub fn begin<F: FnOnce() + 'static>(
        self: &Rc<Self>,
        client: CodexAppServerClient,
        thread_id: String,
        turn_id: String,
        logger: Rc<dyn AgentLogger>,
        on_rejection: F,
    ) -> impl Future<Output = bool> + use<F> {
        if let Some((_, acknowledgement)) = self.attempt.borrow().as_ref() {
            return acknowledgement.clone();
        }
        let generation = self.next_generation.get();
        self.next_generation.set(generation + 1);
        // Armed before the spawn: an attempt that fails, panics or is dropped
        // before it settles is cleared and rejected, so the caller can restore
        // its turn state and the next interrupt sends again. An acknowledged
        // attempt disarms it and stays current.
        let mut reject = defer({
            let owner = Rc::downgrade(self);
            let logger = logger.clone();
            let mut on_rejection = Some(on_rejection);
            move || {
                let Some(owner) = owner.upgrade() else {
                    return;
                };
                let cleared = match owner.attempt.try_borrow_mut() {
                    Ok(mut attempt)
                        if attempt
                            .as_ref()
                            .is_some_and(|(current, _)| *current == generation) =>
                    {
                        attempt.take().is_some()
                    }
                    _ => false,
                };
                if cleared
                    && let Some(on_rejection) = on_rejection.take()
                    && let Err(report) = contain_sync(INTERRUPT_SITE, on_rejection)
                {
                    report.log_agent(logger.as_ref(), "Codex interrupt rejection panicked", &[]);
                }
            }
        });
        let (panic_logger, panic_turn_id) = (logger.clone(), turn_id.clone());
        let acknowledgement = contain_future(INTERRUPT_SITE, async move {
            let result = client
                .request(
                    "turn/interrupt",
                    Some(&json!({
                        "threadId": thread_id, "turnId": turn_id,
                    })),
                    None,
                )
                .await;
            test_fault::maybe_panic(INTERRUPT_SITE);
            match result {
                Ok(_) => {
                    reject.disarm();
                    true
                }
                Err(error) => {
                    drop(reject);
                    logger.warn(
                        "Codex turn interruption failed",
                        Some(&IndexMap::from([
                            ("turnId".into(), Opaque::from_value(json!(turn_id))),
                            ("error".into(), Opaque::from_value(json!(error.to_string()))),
                        ])),
                    );
                    false
                }
            }
        })
        .map(move |contained| {
            contained.unwrap_or_else(|report| {
                report.log_agent(
                    panic_logger.as_ref(),
                    "Codex turn interruption panicked",
                    &[("turnId", json!(panic_turn_id))],
                );
                false
            })
        })
        .boxed_local()
        .shared();
        *self.attempt.borrow_mut() = Some((generation, acknowledgement.clone()));
        tokio::task::spawn_local(acknowledgement.clone());
        acknowledgement
    }
}
