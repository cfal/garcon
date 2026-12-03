use garcon_cli::{
    connection_options::CliConnectionOptions,
    executor_args::{EXECUTOR_STRING_OPTIONS, ExecutorOperation, parse_executor_cli_command},
    parse_options::{OptionSpec, OptionType, parse_options},
    shared_options::SHARED_PARSE_OPTIONS,
    ticket_args::{TicketOperation, parse_ticket_cli_command, ticket_parse_options},
};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use serde_json::json;

fn connection() -> CliConnectionOptions {
    CliConnectionOptions {
        config_dir: "/config".into(),
        runtime: RuntimeSelection::Controller,
        server_url: None,
    }
}

#[test]
fn executor_options_parse_without_the_ticket_option_table() {
    let specs = SHARED_PARSE_OPTIONS
        .iter()
        .copied()
        .chain(
            EXECUTOR_STRING_OPTIONS
                .iter()
                .map(|&name| OptionSpec::new(name, OptionType::String)),
        )
        .collect::<Vec<_>>();
    let parse = |args| {
        parse_executor_cli_command(
            &parse_options(args, &specs).unwrap(),
            connection(),
            "/workspace",
        )
        .map(|command| command.operation)
    };
    assert!(matches!(
        parse(&["executor", "create", "--label", "Worker", "--direction", "executor-connects"]).unwrap(),
        ExecutorOperation::Create { request } if request.label == "Worker"
    ));
    assert!(matches!(
        parse(&["executor", "wait", "local", "--ready"]).unwrap(),
        ExecutorOperation::Wait { id, .. } if id == "local"
    ));
    assert!(
        parse(&[
            "executor",
            "create",
            "--label",
            "One",
            "--label",
            "Two",
            "--direction",
            "executor-connects",
        ])
        .unwrap_err()
        .message
        .contains("may be used only once")
    );
}

#[test]
fn ticket_options_own_title_cwd_labels_and_ready_without_the_top_level_table() {
    let specs = ticket_parse_options().collect::<Vec<_>>();
    let parse = |args| {
        parse_ticket_cli_command(
            &parse_options(args, &specs).unwrap(),
            connection(),
            "/workspace",
        )
        .unwrap()
    };
    let created = parse(&[
        "ticket",
        "create",
        "--title",
        "Synthetic",
        "--cwd",
        "/project",
        "--label",
        "one",
        "--label",
        "two",
    ]);
    assert_eq!(created.cwd.as_deref(), Some("/project"));
    let TicketOperation::Mutate(created) = created.operation else {
        panic!("expected ticket creation");
    };
    let created = serde_json::to_value(created).unwrap();
    assert_eq!(created["action"], "create");
    assert_eq!(created["input"]["title"], "Synthetic");
    assert_eq!(created["input"]["labels"], json!(["one", "two"]));
    let listed = serde_json::to_value(parse(&["ticket", "list", "--ready"]).operation).unwrap();
    assert_eq!(listed["action"], "list");
    assert_eq!(listed["query"]["ready"], true);
}
