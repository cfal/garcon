use std::rc::Rc;

use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_contract::{
    cli_runtime_paths::cli_gateway_runtime_file,
    server_runtime::{CliRuntimeDescriptor, RuntimeEndpoint, parse_cli_runtime_descriptor},
};
use garcon_execution::{
    executor_manager_ports::BindReverseRequests,
    remote_client::cli_dispatcher::{
        CliDispatchAccess, ControllerCliDispatcher, ControllerCliRoutes,
    },
};
use garcon_js::json::from_slice;
use garcon_link::message_session::SessionError;

use super::Fixture;

pub const CONTROLLER: &str = "controller";

pub fn bind_dispatcher(routes: Rc<dyn ControllerCliRoutes>) -> BindReverseRequests {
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
        rpc.handle(Rc::new(move |call, signal, guard, _| {
            let endpoint = endpoint.clone();
            let dispatcher = dispatcher.clone();
            Box::pin(async move {
                assert_eq!(call.method, "controllerCli.request");
                assert!(call.integration_id.is_empty());
                let access = CliDispatchAccess::from_rpc(
                    &endpoint.upgrade().unwrap(),
                    signal,
                    Rc::new(|| Ok(())),
                    Rc::new(|| Ok(())),
                );
                let reply = dispatcher
                    .request(call.request.as_value(), &access, &guard)
                    .await
                    .map_err(SessionError::from)?;
                Ok(Some(serde_json::to_value(reply).unwrap().into()))
            })
        }));
    })
}

pub async fn gateway(fixture: &Fixture) -> RuntimeEndpoint {
    fixture.start_cli_gateway().await;
    let raw = std::fs::read(cli_gateway_runtime_file(&fixture.project)).unwrap();
    let CliRuntimeDescriptor::ExecutorCli(gateway) =
        parse_cli_runtime_descriptor(&from_slice(&raw).unwrap()).unwrap()
    else {
        panic!("expected worker gateway descriptor");
    };
    gateway.endpoint
}
