use garcon_cases::{CaseError, replay, text, unknown};
use garcon_http::app_title::{
    PublicAppTitle, app_title_bootstrap_script, apply_manifest_title, escape_html,
    inject_app_title_into_shell,
};
use serde_json::{Value, json};

fn title_input(function: &str, value: Option<&Value>) -> Result<PublicAppTitle, CaseError> {
    serde_json::from_value(unknown(function, value)?.into_owned())
        .map_err(|error| CaseError::unhandled(&format!("{function}: {error}")))
}

#[test]
fn renders_titles_and_manifests_as_the_original_does() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/app-title"),
        |function, args| {
            let input = || text(function, args.first()).map(|value| value.unwrap_or_default());
            match function {
                "escapeHtml" => Ok(json!(escape_html(input()?))),
                "appTitleBootstrapScript" => Ok(json!(app_title_bootstrap_script(&title_input(
                    function,
                    args.first(),
                )?))),
                "injectAppTitleIntoShell" => Ok(json!(inject_app_title_into_shell(
                    input()?,
                    &title_input(function, args.get(1))?,
                ))),
                "applyManifestTitle" => Ok(json!(
                    apply_manifest_title(input()?, &title_input(function, args.get(1))?)
                        .map_err(|error| CaseError::unhandled(&format!("{function}: {error}")))?
                )),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}

#[test]
fn rejects_a_malformed_manifest() {
    assert!(apply_manifest_title("{", &PublicAppTitle::default()).is_err());
}

fn title(title: &str) -> PublicAppTitle {
    PublicAppTitle {
        title: title.into(),
        version: 3,
    }
}

#[test]
fn injects_app_title_into_the_spa_shell() {
    let html = inject_app_title_into_shell(
        "<head><title>Garcon</title></head>",
        &title("Garcon - Work"),
    );
    assert!(html.contains("<title>Garcon - Work</title>"));
    assert!(html.contains("__GARCON_APP_TITLE__"));
}

#[test]
fn escapes_app_title_while_injecting_shell_metadata() {
    let html = inject_app_title_into_shell(
        r#"<head><meta name="apple-mobile-web-app-title" content="Garcon" /><title>Garcon</title></head>"#,
        &title("Team <script>"),
    );
    assert!(html.contains("<title>Team &lt;script&gt;</title>"));
    assert!(html.contains(r#"content="Team &lt;script&gt;""#));
    assert!(!html.contains("<title>Team <script></title>"));
}

#[test]
fn applies_app_title_to_manifest_name_and_short_name() {
    let raw = apply_manifest_title(
        r#"{"name":"Garcon","short_name":"Garcon"}"#,
        &title("Garcon - Work"),
    )
    .unwrap();
    assert_eq!(
        garcon_js::json::from_str::<Value>(&raw).unwrap(),
        json!({"name":"Garcon - Work","short_name":"Garcon - Work"})
    );
}
