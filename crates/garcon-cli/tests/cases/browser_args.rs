use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::args::{Command, parse_cli_args};
use garcon_contract::config_dir::ConfigDirectoryEnvironment;
use garcon_js::json;

#[test]
fn browser_scroll_ref_alone_means_scroll_into_view() {
    let environment = ConfigDirectoryEnvironment {
        garcon_config_dir: None,
        home: None,
    };
    for runtime in ["controller", "executor"] {
        let parsed = parse_cli_args(
            &[
                "--config-dir",
                "/synthetic/config",
                "--runtime",
                runtime,
                "browser",
                "scroll",
                "t1",
                "--ref",
                "e6",
            ],
            &environment,
            None,
            "/synthetic/work",
        )
        .expect("ref only");
        let Command::Browser(command) = parsed.command else {
            panic!("browser")
        };
        assert_eq!(
            serde_json::to_value(command).unwrap()["operation"]["action"],
            serde_json::json!({"action":"scroll","ref":"e6","deltaX":0.0,"deltaY":0.0})
        );
    }
}

#[test]
#[cfg_attr(windows, ignore = "The cases use POSIX paths")]
fn browser_commands_parse_into_executor_targeted_operations() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/browser-args"),
        |function, args| {
            if function != "parseBrowserCommand" {
                return Err(CaseError::unhandled(function));
            }
            let args: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let argv = ["--config-dir", "/synthetic/config", "browser"]
                .into_iter()
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>();
            let environment = ConfigDirectoryEnvironment {
                garcon_config_dir: None,
                home: None,
            };
            let parsed =
                parse_cli_args(&argv, &environment, None, "/synthetic/work").map_err(|error| {
                    CaseError::new("CliError", error.message)
                        .with_property("phase", error.phase.to_string())
                        .with_property("exitCode", error.exit_code as u8)
                })?;
            let Command::Browser(command) = parsed.command else {
                return Err(CaseError::new("CliError", "not a browser command"));
            };
            Ok(json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap())
        },
    );
}
