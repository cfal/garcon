use garcon_cases::{CaseError, replay, text};
use garcon_cli::discovery::{InvalidServerUrl, parse_loopback_server_url};
use garcon_contract::base_path::InvalidBasePath;
use serde_json::json;

#[test]
fn loopback_urls_match_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/discovery"),
        |function, args| {
            if function != "parseLoopbackServerUrl" {
                return Err(CaseError::unhandled(function));
            }
            let url = text(function, args.first())?.expect("recorded URL string");
            parse_loopback_server_url(url).map(|url| json!(url)).map_err(|error| {
                let mut result = CaseError::new("CliError", error.message);
                if let Some(cause) = error.cause.as_deref() {
                    let value = if let Some(url) = cause.downcast_ref::<InvalidServerUrl>() {
                        json!({"$":"error", "name":"TypeError", "message":url.to_string(), "properties":{"code":"ERR_INVALID_URL", "input":url.input}})
                    } else {
                        assert!(cause.is::<InvalidBasePath>(), "unexpected cause {cause:?}");
                        json!({"$":"error", "name":"Error", "message":cause.to_string(), "properties":{}})
                    };
                    result = result.with_property("cause", value);
                }
                result
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })
        },
    );
}
