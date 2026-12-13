use std::cell::Cell;
use std::rc::{Rc, Weak};

use garcon_base::domain_error::DomainError;
use garcon_contract::browser::{BrowserEvent, BrowserFrame};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::browser::{BrowserEventSink, BrowserFrameSink, ExecutionBrowserService};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_link::browser_protocol::{BrowserFrameNotification, BrowserNotification};
use garcon_link::rpc::{ExecutorRpc, RpcResult};
use garcon_link::rpc_protocol::RpcMethod;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::executor_rpc_server::{reply, reply_void, shared_error};

struct SessionSink {
    connection_id: String,
    rpc: Weak<ExecutorRpc>,
}

impl BrowserEventSink for SessionSink {
    fn offer_metadata(&self, event: &BrowserEvent) -> bool {
        self.rpc.upgrade().is_none_or(|rpc| {
            !rpc.transport.connected()
                || rpc.offer_browser_metadata(&BrowserNotification {
                    event: event.clone(),
                })
        })
    }

    fn connection_id(&self) -> &str {
        &self.connection_id
    }

    fn send_event(&self, event: &BrowserEvent) {
        if let Some(rpc) = self.rpc.upgrade() {
            rpc.publish_browser_event(&BrowserNotification {
                event: event.clone(),
            });
        }
    }
}

pub(crate) struct BrowserFrameRoute {
    route_id: String,
    rpc: Weak<ExecutorRpc>,
}

impl BrowserFrameRoute {
    pub(crate) fn new(bulk: &Rc<ExecutorRpc>) -> Rc<Self> {
        Rc::new(Self {
            route_id: bulk.transport.id.clone(),
            rpc: Rc::downgrade(bulk),
        })
    }
}

struct BrowserStream {
    route: Rc<BrowserFrameRoute>,
    id: String,
}

impl BrowserFrameSink for BrowserStream {
    fn stream_id(&self) -> &str {
        &self.id
    }
    fn route_id(&self) -> &str {
        &self.route.route_id
    }

    fn offer_frame(&self, frame: &BrowserFrame) -> bool {
        self.route.rpc.upgrade().is_some_and(|rpc| {
            rpc.offer_browser_frame(&BrowserFrameNotification {
                stream_id: self.id.clone(),
                frame: frame.clone(),
            })
        })
    }
}

pub(crate) struct BrowserRpcServer {
    service: Option<Rc<dyn ExecutionBrowserService>>,
    rpc: Weak<ExecutorRpc>,
    connection_id: String,
    subscribed: Cell<bool>,
}

impl BrowserRpcServer {
    pub(crate) fn new(
        service: Option<Rc<dyn ExecutionBrowserService>>,
        rpc: &Rc<ExecutorRpc>,
    ) -> Self {
        Self {
            service,
            rpc: Rc::downgrade(rpc),
            connection_id: format!("session-{}", uuid::Uuid::new_v4()),
            subscribed: Cell::new(false),
        }
    }

    pub(crate) async fn handle(
        &self,
        method: RpcMethod,
        request: &Value,
        signal: CancellationToken,
        frames: Option<Rc<BrowserFrameRoute>>,
    ) -> RpcResult {
        let options = ExecutorCallOptions {
            signal: Some(signal),
            ..Default::default()
        };
        let dispatch = || {
            Some(garcon_interface::browser::BrowserCall::Executor(
                options.clone(),
            ))
        };
        let service = self
            .service
            .as_ref()
            .ok_or_else(|| shared_error(browser_unsupported()))?;
        match method {
            RpcMethod::BrowserSubscribe => {
                let sink = Rc::new(SessionSink {
                    connection_id: self.connection_id.clone(),
                    rpc: Weak::clone(&self.rpc),
                });
                self.subscribed.set(true);
                reply(service.subscribe(sink, Some(options)).await)
            }
            RpcMethod::BrowserList => {
                use garcon_link::browser_protocol::BrowserInventory;
                match decode(request)? {
                    BrowserInventory::Viewer => reply(service.list(dispatch()).await),
                    BrowserInventory::Agent { policy } => {
                        let check = || Ok(policy.clone());
                        reply(
                            service
                                .list(Some(garcon_interface::browser::BrowserCall::Controller(
                                    &check,
                                )))
                                .await,
                        )
                    }
                }
            }
            RpcMethod::BrowserOpen => reply(service.open(decode(request)?, dispatch()).await),
            RpcMethod::BrowserClose => reply(service.close(decode(request)?, dispatch()).await),
            RpcMethod::BrowserNavigate => {
                reply(service.navigate(decode(request)?, dispatch()).await)
            }
            RpcMethod::BrowserControl => reply(service.control(decode(request)?, dispatch()).await),
            RpcMethod::BrowserDialog => reply(service.dialog(decode(request)?, dispatch()).await),
            RpcMethod::BrowserWatch => {
                let frames = frames.ok_or_else(|| {
                    shared_error(DomainError::new_validation(
                        "Browser watches belong to a bulk session.",
                    ))
                })?;
                let watch: garcon_link::browser_protocol::BrowserWatch = decode(request)?;
                if !garcon_contract::browser::is_valid_browser_id(&watch.stream_id) {
                    return Err(shared_error(DomainError::new_validation(
                        "Invalid browser stream.",
                    )));
                }
                reply_void(
                    service
                        .watch(
                            watch.request,
                            Rc::new(BrowserStream {
                                route: frames,
                                id: watch.stream_id,
                            }),
                        )
                        .await,
                )
            }
            RpcMethod::BrowserInput => reply_void(service.input(decode(request)?).await),
            RpcMethod::BrowserResize => reply_void(service.resize(decode(request)?).await),
            RpcMethod::BrowserAutomate => {
                reply(service.automate(decode(request)?, dispatch()).await)
            }
            _ => Err(shared_error(DomainError::new_validation(format!(
                "Unknown browser method: {method}"
            )))),
        }
    }

    pub(crate) fn end_frames(&self, route: &BrowserFrameRoute) {
        if let Some(service) = &self.service {
            service.end_frames(&route.route_id);
        }
    }

    pub(crate) fn disconnect(&self) {
        if let Some(service) = &self.service
            && self.subscribed.replace(false)
        {
            service.unsubscribe(&self.connection_id);
        }
    }
}

pub(crate) fn browser_unsupported() -> DomainError {
    DomainError::new(
        ErrorCode::BROWSER_UNSUPPORTED,
        "Browser tabs require a Linux or macOS executor.",
        501,
        false,
    )
}

fn decode<T: DeserializeOwned>(
    request: &Value,
) -> Result<T, garcon_link::message_session::SessionError> {
    T::deserialize(request).map_err(|error| {
        shared_error(DomainError::new_validation(format!(
            "Invalid browser request: {error}"
        )))
    })
}
