use std::{cell::RefCell, rc::Rc};

use garcon_interface::{host::AgentLogger, resources::ExecutorResult};

use crate::app_server::{
    client::{CodexAppServerClient, CodexAppServerEvent},
    protocol::{JsonRpcNotification, JsonRpcServerRequest},
};

use super::wire_client;

pub enum BufferedClientEvent {
    Notification(JsonRpcNotification),
    ServerRequest(JsonRpcServerRequest),
}

type Dispatch = dyn Fn(&CodexAppServerClient, BufferedClientEvent) -> ExecutorResult<()>;

enum Admission {
    Buffering(Vec<BufferedClientEvent>),
    Active,
}

#[derive(Clone)]
pub struct CodexClientEvents {
    client: CodexAppServerClient,
    admission: Rc<RefCell<Admission>>,
    dispatch: Rc<Dispatch>,
}

impl CodexClientEvents {
    pub fn buffer(
        client: &CodexAppServerClient,
        logger: Rc<dyn AgentLogger>,
        dispatch: impl Fn(&CodexAppServerClient, BufferedClientEvent) -> ExecutorResult<()> + 'static,
        on_exit: impl Fn(&CodexAppServerClient, i32) -> ExecutorResult<()> + 'static,
    ) -> Self {
        let events = Self {
            client: client.clone(),
            admission: Rc::new(RefCell::new(Admission::Buffering(Vec::new()))),
            dispatch: Rc::new(dispatch),
        };
        let admission = events.admission.clone();
        let dispatch = events.dispatch.clone();
        wire_client(client, logger, move |client, event| {
            let event = match event {
                CodexAppServerEvent::Notification(note) => {
                    BufferedClientEvent::Notification(note.clone())
                }
                CodexAppServerEvent::ServerRequest(request) => {
                    BufferedClientEvent::ServerRequest(request.clone())
                }
                CodexAppServerEvent::Exit(code) => return on_exit(client, *code),
                _ => return Ok(()),
            };
            {
                let mut admission = admission.borrow_mut();
                if let Admission::Buffering(events) = &mut *admission {
                    events.push(event);
                    return Ok(());
                }
            }
            dispatch(client, event)
        });
        events
    }

    pub fn release(&self) -> ExecutorResult<()> {
        let events = {
            let mut state = self.admission.borrow_mut();
            match &mut *state {
                Admission::Buffering(events) => {
                    let buffered = std::mem::take(events);
                    *state = Admission::Active;
                    buffered
                }
                Admission::Active => return Ok(()),
            }
        };
        for event in events {
            (self.dispatch)(&self.client, event)?;
        }
        Ok(())
    }

    pub fn discard(&self) {
        *self.admission.borrow_mut() = Admission::Active;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{cell::Cell, os::unix::fs::PermissionsExt, time::Duration};

    use futures::FutureExt;
    use serde_json::Value;
    use tokio::task::LocalSet;

    use crate::app_server::{
        cli::{CodexCommandSource, ResolvedCodexCli},
        client::CodexAppServerClientOptions,
        runtime_support::NoopLogger,
    };

    use super::*;

    async fn fixture_client() -> (tempfile::TempDir, CodexAppServerClient) {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("fake-codex");
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/app-server-fixture.ts"
        );
        tokio::fs::write(
            &binary,
            format!(
                "#!/bin/sh\nexec bun '{}' \"$@\"\n",
                script.replace('\'', "'\\''")
            ),
        )
        .await
        .unwrap();
        tokio::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
            .await
            .unwrap();
        let client =
            CodexAppServerClient::new(CodexAppServerClientOptions::new(Rc::new(move |_| {
                let command = binary.to_str().unwrap().to_owned();
                async move {
                    Ok(ResolvedCodexCli {
                        command,
                        source: CodexCommandSource::Path,
                    })
                }
                .boxed_local()
            })));
        (directory, client)
    }

    #[tokio::test]
    async fn the_client_keeps_its_wiring_until_it_shuts_down() {
        LocalSet::new()
            .run_until(async {
                let (_directory, client) = fixture_client().await;
                let logger = Rc::new(NoopLogger);
                let held = Rc::strong_count(&logger);
                let received = Rc::new(Cell::new(0));
                let events = CodexClientEvents::buffer(
                    &client,
                    logger.clone(),
                    {
                        let received = received.clone();
                        move |_, _| {
                            received.set(received.get() + 1);
                            Ok(())
                        }
                    },
                    |_, _| Ok(()),
                );
                events.discard();
                drop(events);
                assert_eq!(Rc::strong_count(&logger), held + 1);
                client
                    .request("send-events", None::<&Value>, Some(Duration::from_secs(3)))
                    .await
                    .unwrap();
                assert_eq!(
                    received.get(),
                    3,
                    "the wiring outlives the handle that installed it"
                );
                client.shutdown().await.unwrap();
                assert_eq!(
                    Rc::strong_count(&logger),
                    held,
                    "shutdown releases the wiring"
                );
            })
            .await;
    }

    #[tokio::test]
    async fn a_dropped_shutdown_still_releases_the_wiring_once_the_process_exits() {
        LocalSet::new()
            .run_until(async {
                let (_directory, client) = fixture_client().await;
                client.connect().await.unwrap();
                let logger = Rc::new(NoopLogger);
                let held = Rc::strong_count(&logger);
                let exited = Rc::new(Cell::new(false));
                let _events = CodexClientEvents::buffer(&client, logger.clone(), |_, _| Ok(()), {
                    let exited = exited.clone();
                    move |_, _| {
                        exited.set(true);
                        Ok(())
                    }
                });
                assert_eq!(Rc::strong_count(&logger), held + 1);
                // The caller polls its shutdown once and goes away before the process exits.
                assert!(client.shutdown().now_or_never().is_none());
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !exited.get() || Rc::strong_count(&logger) != held {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the shutdown task releases the wiring without a caller");
            })
            .await;
    }

    #[tokio::test]
    async fn buffers_early_notifications_and_requests_in_wire_order_until_activation() {
        LocalSet::new()
            .run_until(async {
                let (_directory, client) = fixture_client().await;
                let methods = Rc::new(RefCell::new(Vec::new()));
                let exit = Rc::new(Cell::new(None));
                let events = CodexClientEvents::buffer(
                    &client,
                    Rc::new(NoopLogger),
                    {
                        let methods = methods.clone();
                        move |_, event| {
                            let method = match event {
                                BufferedClientEvent::Notification(note) => note.method,
                                BufferedClientEvent::ServerRequest(request) => request.method,
                            };
                            methods.borrow_mut().push(method);
                            Ok(())
                        }
                    },
                    {
                        let exit = exit.clone();
                        move |_, code| {
                            exit.set(Some(code));
                            Ok(())
                        }
                    },
                );
                client
                    .request("send-events", None::<&Value>, Some(Duration::from_secs(3)))
                    .await
                    .unwrap();
                assert!(methods.borrow().is_empty());
                events.release().unwrap();
                events.release().unwrap();
                assert_eq!(methods.borrow().as_slice(), ["one", "two", "approve"]);
                client
                    .request("send-events", None::<&Value>, Some(Duration::from_secs(3)))
                    .await
                    .unwrap();
                assert_eq!(
                    methods.borrow().as_slice(),
                    ["one", "two", "approve", "one", "two", "approve"]
                );

                let dispatched = Rc::new(Cell::new(0));
                let rejected = CodexClientEvents::buffer(
                    &client,
                    Rc::new(NoopLogger),
                    {
                        let dispatched = dispatched.clone();
                        move |_, _| {
                            dispatched.set(dispatched.get() + 1);
                            Ok(())
                        }
                    },
                    |_, _| Ok(()),
                );
                client
                    .request("send-events", None::<&Value>, Some(Duration::from_secs(3)))
                    .await
                    .unwrap();
                rejected.discard();
                rejected.release().unwrap();
                assert_eq!(dispatched.get(), 0);
                client
                    .request("send-events", None::<&Value>, Some(Duration::from_secs(3)))
                    .await
                    .unwrap();
                assert_eq!(dispatched.get(), 3);

                client.shutdown().await.unwrap();
                assert_eq!(exit.get(), Some(0));
            })
            .await;
    }
}
