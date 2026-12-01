use garcon_cases::{CaseError, replay, text};
use garcon_cli::{
    chat_catalog::{ChatsCliCommand, build_chat_catalog_result, format_chat_catalog_result},
    connection_options::CliConnectionOptions,
};
use garcon_contract::{chat_list::parse_chat_list_response, cli_runtime_paths::RuntimeSelection};
use serde_json::json;

#[test]
fn chat_catalog_filters_paginates_and_formats_like_the_original() {
    let raw = garcon_js::json::from_str(include_str!("../fixtures/chat-catalog.json")).unwrap();
    let response = parse_chat_list_response(&raw).unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-catalog"),
        |function, args| {
            if function != "catalogPage" {
                return Err(CaseError::unhandled(function));
            }
            let command = ChatsCliCommand {
                connection: CliConnectionOptions {
                    config_dir: "/synthetic".into(),
                    runtime: RuntimeSelection::Controller,
                    server_url: None,
                },
                filter: text(function, args.first())?.unwrap().into(),
                limit: args[1].as_u64().unwrap(),
                offset: args[2].as_u64().unwrap(),
                json: args[3].as_bool().unwrap(),
            };
            let result = build_chat_catalog_result(&command, &response).map_err(|error| {
                CaseError::new("CliError", error.message)
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })?;
            Ok(json!(
                format_chat_catalog_result(&result, command.json).unwrap()
            ))
        },
    );
}
