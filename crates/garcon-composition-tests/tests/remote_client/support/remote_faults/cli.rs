use std::{cell::Cell, rc::Rc};

use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_cli::client::{
    GarconClient,
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
};
use garcon_contract::{
    cli_runtime_paths::RuntimeSelection,
    script_permissions::{CliDefaults, CliPermissions},
};
use garcon_link::{message_session::SessionError, rpc_lane::RpcLane, rpc_protocol::RpcMethod};
use garcon_remote_client::{
    executor_manager_ports::BindReverseRequests,
    remote_client::cli_dispatcher::{
        CliDispatchAccess, ControllerCliDispatcher, ControllerCliRoutes,
    },
};

pub(crate) const CONTROLLER: &str = "controller";

pub(crate) fn bind_dispatcher(routes: Rc<dyn ControllerCliRoutes>) -> BindReverseRequests {
    bind(routes, None)
}

pub(crate) fn bind_discoverable_dispatcher(
    routes: Rc<dyn ControllerCliRoutes>,
) -> (BindReverseRequests, Rc<Cell<bool>>) {
    let described = Rc::new(Cell::new(false));
    (bind(routes, Some(described.clone())), described)
}

fn bind(
    routes: Rc<dyn ControllerCliRoutes>,
    described: Option<Rc<Cell<bool>>>,
) -> BindReverseRequests {
    let dispatcher = Rc::new(ControllerCliDispatcher::new(
        routes,
        CONTROLLER.into(),
        None,
        Rc::new(|| false),
        Rc::new(ActivityTracker::default()),
    ));
    Rc::new(move |rpc| {
        let endpoint = Rc::downgrade(&rpc);
        let dispatcher = dispatcher.clone();
        let described = described.clone();
        rpc.handle(Rc::new(move |call, signal, guard, _| {
            let endpoint = endpoint.clone();
            let dispatcher = dispatcher.clone();
            let described = described.clone();
            Box::pin(async move {
                assert!(call.integration_id.is_empty());
                let rpc = endpoint.upgrade().unwrap();
                let access =
                    CliDispatchAccess::from_rpc(
                        &rpc,
                        signal,
                        Rc::new(|| {
                            Ok(CliPermissions::from_legacy(true)
                                .resolve(&CliDefaults::default(), true))
                        }),
                    );
                if call.method == RpcMethod::ControllerCliDescribe {
                    let described = described.as_ref().expect("unexpected CLI context request");
                    assert_eq!(rpc.transport.lane, RpcLane::Primary);
                    assert!(call.request.as_value().is_null());
                    assert!(!described.replace(true), "duplicate CLI context request");
                    let reply = dispatcher
                        .describe(&access, &guard)
                        .map_err(|error| -> SessionError { Rc::new(error) })?;
                    return Ok(Some(serde_json::to_value(reply).unwrap().into()));
                }
                assert_eq!(call.method, RpcMethod::ControllerCliRequest);
                assert!(described.as_ref().is_none_or(|described| described.get()));
                let reply = dispatcher
                    .request(call.request.as_value(), &access, &guard)
                    .await
                    .map_err(SessionError::from)?;
                Ok(Some(serde_json::to_value(reply).unwrap().into()))
            })
        }));
    })
}

pub(crate) async fn discover_client(config_dir: &str, runtime: RuntimeSelection) -> GarconClient {
    let discovered = discover_runtime(RuntimeDiscoveryOptions {
        config_dir,
        runtime,
        signal: None,
    })
    .await
    .unwrap();
    let client = GarconClient::new(discovered.connection);
    assert_eq!(client.server_instance_id(), CONTROLLER);
    client
}
