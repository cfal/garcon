use garcon_agent_codex::app_server::cli::{
    CodexCommandSource, assert_compatible_codex, resolve_codex_cli,
};
use garcon_cases::{CaseError, replay, text};
use serde_json::json;

#[test]
fn selects_the_executor_override_or_its_native_path_command_without_invoking_a_shell() {
    let native = if cfg!(windows) { "codex.exe" } else { "codex" };
    for value in [None, Some(" ")] {
        let resolved = resolve_codex_cli(value).unwrap();
        assert_eq!(resolved.command, native);
        assert_eq!(resolved.source, CodexCommandSource::Path);
    }

    let absolute = if cfg!(windows) {
        r"C:\Program Files\codex.exe"
    } else {
        "/opt/selected codex"
    };
    let resolved = resolve_codex_cli(Some(&format!(" {absolute} "))).unwrap();
    assert_eq!(resolved.command, absolute);
    assert_eq!(resolved.source, CodexCommandSource::Env);

    let relative = resolve_codex_cli(Some("./tools/selected codex")).unwrap();
    let absolute = std::env::current_dir()
        .unwrap()
        .join("tools")
        .join("selected codex");
    assert_eq!(std::path::Path::new(&relative.command), absolute);
    assert_eq!(relative.source, CodexCommandSource::Env);

    let bare = resolve_codex_cli(Some("codex-preview")).unwrap();
    assert_eq!(bare.command, "codex-preview");
    assert_eq!(bare.source, CodexCommandSource::Env);
}

#[test]
fn app_server_version_matches_the_cli_tests_and_boundary_inputs() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/app-server-version"
        ),
        |function, args| {
            if function != "assertCompatibleCodex" {
                return Err(CaseError::unhandled(function));
            }
            let user_agent = text(function, args.first())?.expect("recorded user agent");
            Ok(match assert_compatible_codex(user_agent) {
                Ok(()) => json!({"$":"undefined"}),
                Err(error) => json!({
                    "$":"error", "name":"Error", "message":error.to_string(), "properties":{},
                }),
            })
        },
    );
}
