//! Paths of the Factory home, settings, sessions, session discovery index, and
//! auth files.

use garcon_interface::resources::ExecutorResult;
use garcon_js::{path::native, trim};

pub fn get_factory_base_home(home_override: Option<&str>) -> ExecutorResult<String> {
    if let Some(value) = home_override.map(trim).filter(|text| !text.is_empty()) {
        return Ok(value.to_owned());
    }
    std::env::home_dir()
        .map(|home| home.to_string_lossy().into_owned())
        .ok_or_else(|| "Home directory is unavailable".into())
}

pub fn get_factory_home(home_override: Option<&str>) -> ExecutorResult<String> {
    Ok(native::join(&[
        &get_factory_base_home(home_override)?,
        ".factory",
    ]))
}

pub fn get_factory_settings_path(home_override: Option<&str>) -> ExecutorResult<String> {
    Ok(native::join(&[
        &get_factory_home(home_override)?,
        "settings.json",
    ]))
}

pub fn get_factory_session_discovery_index_path(
    home_override: Option<&str>,
) -> ExecutorResult<String> {
    Ok(native::join(&[
        &get_factory_home(home_override)?,
        "cache",
        "session-discovery-index.json",
    ]))
}

pub fn get_factory_sessions_root(home_override: Option<&str>) -> ExecutorResult<String> {
    Ok(native::join(&[
        &get_factory_home(home_override)?,
        "sessions",
    ]))
}

pub fn get_factory_auth_paths(home_override: Option<&str>) -> ExecutorResult<[String; 3]> {
    let home = get_factory_home(home_override)?;
    Ok(["auth.json", "auth.v2.file", "auth.v2.key"].map(|name| native::join(&[&home, name])))
}
