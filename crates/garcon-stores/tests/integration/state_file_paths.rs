use std::path::Path;

use garcon_contract::config_dir::{ConfigDirectoryEnvironment, resolve_config_directory};
use garcon_js::path::native;

const STATE_FILES: [&str; 11] = [
    "auth.json",
    "auth-sessions.json",
    "notifications.json",
    "api-providers.json",
    "project-settings.json",
    "executors.json",
    "scheduled-prompts.json",
    "chat-boards.json",
    "snippets.json",
    "preambles.json",
    "api-provider-assignments.json",
];

#[cfg(not(windows))]
const CWD: &str = "/srv/garcon-cwd";
#[cfg(windows)]
const CWD: &str = "C:\\garcon-cwd";

#[cfg(not(windows))]
const DIRECTORY_SHAPES: [&str; 15] = [
    "/",
    "/home/user/.garcon",
    "/home/user/.garcon/",
    "/home/user//.garcon",
    "/home/user/./.garcon",
    "/home/user/tmp/../.garcon",
    "/home/caf\u{e9}/.garcon",
    "relative",
    "relative/workspace-default",
    "./relative",
    "../relative",
    "relative//nested/",
    ".",
    "..",
    "caf\u{e9}",
];
#[cfg(windows)]
const DIRECTORY_SHAPES: [&str; 14] = [
    "C:\\",
    "C:\\Users\\user\\.garcon",
    "C:/Users/user/.garcon",
    "C:\\Users\\user\\.garcon\\",
    "C:\\Users\\user\\\\.garcon",
    "C:\\Users\\user\\.\\.garcon",
    "C:\\Users\\user\\tmp\\..\\.garcon",
    "\\\\server\\share",
    "\\\\server\\share\\garcon",
    "relative",
    ".\\relative",
    "..\\relative",
    "relative\\\\nested\\",
    ".",
];

fn resolved_directories() -> Vec<String> {
    let environment = ConfigDirectoryEnvironment::default();
    DIRECTORY_SHAPES
        .iter()
        .flat_map(|shape| {
            let workspace = native::resolve(CWD, &[shape]);
            let config = if native::is_absolute(shape) {
                vec![resolve_config_directory(Some(shape), &environment, None).unwrap()]
            } else {
                Vec::new()
            };
            std::iter::once(workspace).chain(config)
        })
        .collect()
}

#[test]
fn resolved_state_directories_join_state_files_like_the_javascript_path_helpers() {
    for directory in resolved_directories() {
        let base = Path::new(&directory);
        for name in STATE_FILES {
            let joined = native::join(&[&directory, name]);
            assert_eq!(
                base.join(name).to_str(),
                Some(joined.as_str()),
                "{directory}"
            );
            assert_eq!(
                Path::new(&joined)
                    .with_file_name("auth-sessions.json")
                    .to_str(),
                Some(native::join(&[&native::dirname(&joined), "auth-sessions.json"]).as_str()),
                "{joined}"
            );
        }
        let canvases = native::join(&[&directory, "chat-canvases"]);
        assert_eq!(
            base.join("chat-canvases").to_str(),
            Some(canvases.as_str()),
            "{directory}"
        );
        let canvas = "01890000-0000-7000-8000-000000000000.json";
        assert_eq!(
            Path::new(&canvases).join(canvas).to_str(),
            Some(native::join(&[&canvases, canvas]).as_str()),
            "{canvases}"
        );
    }
}
