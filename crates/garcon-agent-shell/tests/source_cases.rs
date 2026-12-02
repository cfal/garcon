use garcon_agent_shell::{
    catalog::ShellFamily,
    source::{parse_submission, shell_invocation},
};
use garcon_cases::{CaseError, replay, text};
use serde_json::json;

#[test]
fn recorded_shell_source_matches() {
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/source"),
        |function, args| {
            let string = |index| {
                text(function, args.get(index))?
                    .ok_or_else(|| CaseError::undeliverable("expected string"))
            };
            match function {
                "parseSubmission" => {
                    let has_unpaired_surrogate = args
                        .first()
                        .and_then(|raw| raw.get("$"))
                        .is_some_and(|marker| marker == "utf16");
                    let submission =
                        parse_submission(string(0)?, has_unpaired_surrogate).map_err(|error| {
                            CaseError::new("AgentIntegrationError", error.to_string())
                                .with_property("code", error.code.as_str())
                                .with_property("retryable", error.retryable)
                        })?;
                    Ok(json!({ "source": submission.source, "format": submission.format }))
                }
                "shellInvocation" => {
                    let family = match string(0)? {
                        "sh" => ShellFamily::Sh,
                        "bash" => ShellFamily::Bash,
                        "zsh" => ShellFamily::Zsh,
                        "fish" => ShellFamily::Fish,
                        _ => return Err(CaseError::undeliverable("expected a shell family")),
                    };
                    Ok(json!(shell_invocation(
                        family,
                        string(1)?,
                        string(2)?,
                        string(3)?
                    )))
                }
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}
