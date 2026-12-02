use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    catalog_output::format_catalog_query_result,
    catalog_query::{ListCliCommand, catalog_listing},
    connection_options::CliConnectionOptions,
};
use garcon_contract::{cli_runtime_paths::RuntimeSelection, start_selection::StartSelectionError};
use serde_json::{Value, json};

#[test]
fn catalog_listings_match_the_original() {
    let catalog: Value =
        garcon_js::json::from_str(include_str!("../fixtures/catalog-query.json")).unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/catalog-query"),
        |function, args| {
            if function != "listCatalog" {
                return Err(CaseError::unhandled(function));
            }
            let args = unknown(function, args.first())?;
            let text = |key: &str| args[key].as_str().map(str::to_owned);
            let command = ListCliCommand {
                resource: text("resource").unwrap(),
                connection: CliConnectionOptions {
                    config_dir: "/synthetic".into(),
                    runtime: RuntimeSelection::Controller,
                    server_url: None,
                },
                json: args["json"].as_bool().unwrap(),
                executor_id: None,
                agent_id: text("agentId"),
                provider_id: text("providerId"),
                endpoint_id: text("endpointId"),
            };
            let result = catalog_listing(&command, &catalog, None).map_err(|error| {
            let mut recorded = CaseError::new("CliError", error.message);
            if let Some(cause) = error.cause.as_deref().and_then(|cause| cause.downcast_ref::<StartSelectionError>()) {
                recorded = recorded.with_property("cause", json!({"$":"error","name":"StartSelectionError","message":cause.message,"properties":{"code":cause.code}}));
            }
            recorded.with_property("phase", error.phase.to_string()).with_property("exitCode", error.exit_code as u8)
        })?;
            Ok(json!(
                format_catalog_query_result(&command.resource, &result, command.json).unwrap()
            ))
        },
    );
}
