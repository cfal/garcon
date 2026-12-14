use crate::{
    remote_fault_test,
    support::{
        cli_calls::{TAGGED_CHAT, TARGET, call_every_client_method},
        remote_faults,
    },
};

use std::{cell::RefCell, collections::BTreeSet, fs, path::Path, rc::Rc};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use garcon_link::cli_protocol::{CLI_OPERATIONS, CliHttpRequest};
use garcon_remote_client::remote_client::cli_dispatcher::{
    CliRouteResponse, ControllerCliRoutes, DelegatedCliContext,
};
use remote_faults::cli::{bind_discoverable_dispatcher, discover_client};
use serde_json::json;
use syn::{ImplItem, ItemImpl, Type, Visibility, visit::Visit};

#[derive(Default)]
struct RecordingRoutes(RefCell<Vec<&'static str>>);

#[async_trait(?Send)]
impl ControllerCliRoutes for RecordingRoutes {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        context.assert_current().unwrap();
        if let Some(target) = request.executor_id.as_deref() {
            assert_eq!(target, TARGET);
            assert_ne!(context.executor_id(), target);
        }
        let operation = request.operation.as_str();
        self.0.borrow_mut().push(operation);
        let (status, body) = if operation == "GET /api/v1/chats/tags" {
            (
                200,
                json!({"success": true, "chatId": TAGGED_CHAT, "tags": []}),
            )
        } else {
            (
                400,
                json!({"error": "Synthetic boundary rejection", "errorCode": "VALIDATION_FAILED", "retryable": false}),
            )
        };
        Some(CliRouteResponse {
            status,
            retry_after: None,
            body: Some(
                stream::iter([Ok(Bytes::from(serde_json::to_vec(&body).unwrap()))]).boxed_local(),
            ),
        })
    }
}

remote_fault_test! {
async fn every_rust_client_operation_is_forwarded_and_nothing_else_is_allowlisted() {
    let routes = Rc::new(RecordingRoutes::default());
    let lanes = Rc::new(RefCell::new(Vec::new()));
    remote_faults::in_both_directions_with_reverse_requests(
        Rc::new({
            let lanes = lanes.clone();
            move |rpc| lanes.borrow_mut().push(rpc)
        }),
        async |fixture| {
            let (bind, described) = bind_discoverable_dispatcher(routes.clone());
            for rpc in lanes.take() {
                bind(rpc);
            }
            fixture.start_cli_gateway().await;
            let client = discover_client(&fixture.project, RuntimeSelection::Executor).await;
            assert!(described.get());
            assert_eq!(
                client.default_executor_id(),
                fixture.client.get_info(None).await.unwrap().executor_id
            );
            let mut sent = 0;
            let mut covered = BTreeSet::new();
            call_every_client_method(&client, |call| {
                let recorded = routes.0.borrow()[sent..].to_vec();
                sent += recorded.len();
                assert_eq!(
                    recorded,
                    call.operations,
                    "{}: {:?}",
                    call.method,
                    call.result.err()
                );
                assert!(covered.insert(call.method.to_owned()));
            })
            .await;
            assert_eq!(
                covered,
                public_client_methods(),
                "Rust client methods exercised"
            );
            let seen: BTreeSet<_> = routes.0.take().into_iter().collect();
            assert_eq!(seen, CLI_OPERATIONS.iter().map(|operation| operation.as_str()).collect());
        },
    )
    .await;
}
}

fn public_client_methods() -> BTreeSet<String> {
    #[derive(Default)]
    struct ClientMethods(BTreeSet<String>);
    impl<'ast> Visit<'ast> for ClientMethods {
        fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
            if item.trait_.is_some()
                || !matches!(&*item.self_ty, Type::Path(path) if path.path.is_ident("GarconClient"))
            {
                return;
            }
            for method in &item.items {
                if let ImplItem::Fn(method) = method {
                    let name = method.sig.ident.to_string();
                    if matches!(method.vis, Visibility::Public(_))
                        && !matches!(
                            name.as_str(),
                            "new" | "server_instance_id" | "default_executor_id" | "workspace_name"
                        )
                    {
                        assert!(self.0.insert(name));
                    }
                }
            }
        }
    }
    fn visit(path: &Path, methods: &mut ClientMethods) {
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                visit(&entry.unwrap().path(), methods);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            methods.visit_file(&syn::parse_file(&fs::read_to_string(path).unwrap()).unwrap());
        }
    }
    let mut methods = ClientMethods::default();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../garcon-cli/src");
    visit(&source.join("client.rs"), &mut methods);
    visit(&source.join("client"), &mut methods);
    methods.0
}
