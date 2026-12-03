use super::*;

const DEFAULT_PROJECT: &str = "/api/v1/tickets/project-default";

#[tokio::test]
async fn keeps_invalid_executor_selectors_inside_the_ticket_error_contract() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let server = controller(root.path()).await;
            let address = client_addr(&server);
            let (status, invalid) = timeout(
                Duration::from_secs(5),
                request(
                    address,
                    "POST",
                    DEFAULT_PROJECT,
                    json!({"directory":"/project","executorId":"invalid"}),
                ),
            )
            .await
            .unwrap();
            assert_eq!(status, 400, "{invalid}");
            assert_eq!(
                invalid,
                json!({"success":false,"error":"Invalid executor ID",
                    "errorCode":"TICKET_VALIDATION_FAILED","retryable":false})
            );
            let (status, offline) = timeout(
                Duration::from_secs(5),
                request(
                    address,
                    "POST",
                    DEFAULT_PROJECT,
                    json!({"directory":"/project"}),
                ),
            )
            .await
            .unwrap();
            assert_eq!(status, 503, "{offline}");
            assert_eq!(offline["errorCode"], "TICKET_PROJECT_UNAVAILABLE");
            server.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn requires_authentication_before_validating_project_default_and_sets_no_store() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let server = Controller::start(
                catalog_config(root.path()),
                Rc::new(UnavailableLocalExecutor),
            )
            .await
            .unwrap();
            for header in ["", "Authorization: Bearer synthetic-invalid-token\r\n"] {
                let (status, headers, body) = timeout(
                    Duration::from_secs(5),
                    request_with_headers(
                        client_addr(&server),
                        "POST",
                        DEFAULT_PROJECT,
                        json!({"executorId":"invalid"}),
                        header,
                    ),
                )
                .await
                .unwrap();
                assert_eq!(status, 401, "{body}");
                assert!(headers.contains("\r\ncache-control: no-store"), "{headers}");
            }
            server.shutdown().await.unwrap();
        })
        .await;
}
