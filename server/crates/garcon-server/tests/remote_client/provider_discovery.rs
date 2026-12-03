//! Native counterpart to server/legacy/server/remote/__tests__/provider-discovery.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use garcon_base::executor_disconnect::as_agent_call_error;
use garcon_contract::api_providers::{ApiProtocol, ModelDiscoveryKind};
use garcon_interface::{
    errors::AgentDeliveryOutcome, execution_runtime::ApiProviderDiscoveryRequest,
};
use remote_faults::in_both_directions;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

remote_fault_test! {
async fn endpoint_discovery_runs_on_the_worker_and_does_not_run_again_after_disposal() {
    in_both_directions(async |fixture| {
        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut requests = fixture.from_controller.observe("request", "apiProviders.discoverModels");
        let request = ApiProviderDiscoveryRequest {
            protocol: ApiProtocol::OpenAiCompatible, base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: Some("synthetic-credential".into()), model_discovery: ModelDiscoveryKind::OpenAiModels,
        };
        let exchange = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut connection = BufReader::new(socket);
            let mut line = String::new();
            connection.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /v1/models HTTP/1.1\r\n");
            let mut authorization = false;
            loop {
                let mut header = String::new();
                assert!(connection.read_line(&mut header).await.unwrap() > 0);
                if header == "\r\n" {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("authorization:") {
                    assert!(value.trim() == "bearer synthetic-credential");
                    authorization = true;
                }
            }
            assert!(authorization, "discovery did not send the fixture credential");
            let payload = r#"{"data":[{"id":"worker-model"}]}"#;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
            connection.get_mut().write_all(response.as_bytes()).await.unwrap();
        };
        let (result, ()) = tokio::join!(fixture.client.discover_api_provider_models(request.clone(), None), exchange);
        let result = result.unwrap();
        assert!(result.success);
        assert_eq!(result.models.unwrap()[0].value, "worker-model");
        let wire = requests.recv().await.unwrap();
        assert_eq!(wire.body["request"]["baseUrl"], request.base_url);
        assert!(wire.body["request"]["apiKey"] == "synthetic-credential");
        fixture.client.dispose().await.unwrap();
        let error = fixture.client.discover_api_provider_models(request, None).await.unwrap_err();
        assert_eq!(as_agent_call_error(error.as_ref()).unwrap().outcome, AgentDeliveryOutcome::NotDispatched);
        assert!(requests.try_recv().is_err());
        assert!(tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept()).await.is_err());
    }).await;
}
}
