use std::{collections::BTreeMap, error::Error, ffi::OsStr, io, path::PathBuf, rc::Rc};

use garcon_agents_common::{
    environment::read_environment::read_environment,
    which::{which, which_async},
};

use garcon_agents_acp::{policy::AcpChildEnv, shutdown::AcpShutdown};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    host::AgentEnvironmentReader,
    resources::ExecutorResult,
};

pub(crate) const ANTIGRAVITY_AUTH_METHODS: [&str; 3] =
    ["oauth-personal", "gemini-api-key", "agent-platform"];

#[derive(Clone)]
pub struct AntigravityConfig {
    environment: Rc<dyn AgentEnvironmentReader>,
    pub(crate) proxy: Rc<dyn garcon_interface::host::AgentProxyReader>,
    pub(crate) shutdown: Option<AcpShutdown>,
}

impl AntigravityConfig {
    pub fn new(environment: Rc<dyn AgentEnvironmentReader>) -> Self {
        Self {
            environment,
            proxy: Rc::new(garcon_interface::host::InheritProxy),
            shutdown: None,
        }
    }

    pub(crate) fn with_shutdown(mut self, shutdown: AcpShutdown) -> Self {
        self.shutdown = Some(shutdown);
        self
    }

    pub fn binary(&self) -> ExecutorResult<String> {
        let command = self.binary_name()?;
        Self::resolved_binary(which(OsStr::new(&command)))
    }

    pub async fn binary_async(&self) -> ExecutorResult<String> {
        let command = self.binary_name()?;
        Self::resolved_binary(which_async(command).await)
    }

    fn binary_name(&self) -> ExecutorResult<String> {
        Ok(
            read_environment(self.environment.as_ref(), "GARCON_ANTIGRAVITY_BINARY")?
                .unwrap_or_else(|| "agy".to_owned()),
        )
    }

    fn resolved_binary(path: Option<PathBuf>) -> ExecutorResult<String> {
        path.map(|path| path.to_string_lossy().into_owned())
            .ok_or_else(|| {
                integration_error(Code::BINARY_NOT_FOUND,
                    "Antigravity CLI not found on this executor. Install agy or set GARCON_ANTIGRAVITY_BINARY.")
            })
    }

    pub fn api_key(&self) -> ExecutorResult<Option<String>> {
        read_environment(self.environment.as_ref(), "GEMINI_API_KEY")
    }

    pub fn auth_method(&self) -> ExecutorResult<&'static str> {
        let configured =
            read_environment(self.environment.as_ref(), "GARCON_ANTIGRAVITY_AUTH_METHOD")?;
        resolve_auth_method(configured.as_deref(), self.api_key()?.is_some())
    }
}

pub fn resolve_auth_method(
    configured: Option<&str>,
    has_api_key: bool,
) -> ExecutorResult<&'static str> {
    match configured {
        Some("oauth-business") => Err(integration_error(
            Code::INVALID_SETTINGS,
            "GARCON_ANTIGRAVITY_AUTH_METHOD=oauth-business is no longer supported; use oauth-personal for Google accounts, including enterprise accounts.",
        )),
        Some(method) => ANTIGRAVITY_AUTH_METHODS
            .into_iter()
            .find(|value| *value == method)
            .ok_or_else(|| {
                integration_error(
                    Code::INVALID_SETTINGS,
                    format!(
                        "GARCON_ANTIGRAVITY_AUTH_METHOD must be one of {}; received {method}.",
                        ANTIGRAVITY_AUTH_METHODS.join(", ")
                    ),
                )
            }),
        None if has_api_key => Ok("gemini-api-key"),
        None => Ok("oauth-personal"),
    }
}

pub fn child_environment(
    config: &AntigravityConfig,
    overrides: &BTreeMap<String, String>,
) -> ExecutorResult<AcpChildEnv> {
    let mut env: AcpChildEnv = std::env::vars_os()
        .filter_map(|(name, value)| {
            Some((name.into_string().ok()?, Some(value.into_string().ok()?)))
        })
        .collect();
    env.remove("GEMINI_API_KEY");
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), Some("true".into()));
    if config.auth_method()? == "gemini-api-key"
        && let Some(key) = config.api_key()?
    {
        env.insert("GEMINI_API_KEY".into(), Some(key));
    }
    env.extend(
        overrides
            .iter()
            .map(|(name, value)| (name.clone(), Some(value.clone()))),
    );
    Ok(env)
}

pub(crate) fn noninteractive_environment(
    config: &AntigravityConfig,
) -> ExecutorResult<AcpChildEnv> {
    let mut env = child_environment(config, &Default::default())?;
    env.remove("DISPLAY");
    env.remove("WAYLAND_DISPLAY");
    Ok(env)
}

pub(crate) fn integration_error(code: Code, message: impl Into<String>) -> Box<dyn Error> {
    AgentIntegrationError::new(code, message, false, None).into()
}

pub(crate) fn classify_launch_error(error: Box<dyn Error>, binary: Option<&str>) -> Box<dyn Error> {
    let Some(error_io) = error.downcast_ref::<io::Error>() else {
        return error;
    };
    let Some(binary) = binary else {
        return error;
    };
    let original_io = error_io
        .source()
        .and_then(|source| source.downcast_ref::<io::Error>())
        .unwrap_or(error_io);
    let Some(message) = unlaunchable_binary_message(original_io, binary) else {
        return error;
    };
    integration_error(
        Code::BINARY_NOT_FOUND,
        format!("Cannot launch Antigravity CLI on this executor: {message}"),
    )
}

#[cfg(unix)]
fn unlaunchable_binary_message(error: &io::Error, binary: &str) -> Option<String> {
    let errno = error.raw_os_error()?;
    let detail = match errno {
        libc::ENOENT => "ENOENT: no such file or directory",
        libc::EACCES => "EACCES: permission denied",
        libc::ENOTDIR => "ENOTDIR: not a directory",
        libc::EISDIR => "EISDIR: illegal operation on a directory",
        libc::ELOOP => "ELOOP: too many symbolic links encountered",
        libc::ENAMETOOLONG => "ENAMETOOLONG: name too long",
        libc::EPERM => "EPERM: operation not permitted",
        libc::ENOEXEC => "ENOEXEC: exec format error",
        #[cfg(target_os = "linux")]
        libc::ELIBBAD => "ELIBBAD: accessing a corrupted shared library",
        #[cfg(target_os = "macos")]
        libc::EBADARCH => "EBADARCH: bad CPU type in executable",
        #[cfg(target_os = "macos")]
        libc::EBADEXEC => "EBADEXEC: bad executable",
        #[cfg(target_os = "macos")]
        libc::EBADMACHO => "EBADMACHO: malformed Mach-O file",
        _ => return None,
    };
    Some(format!("{detail}, posix_spawn '{binary}'"))
}

#[cfg(not(unix))]
fn unlaunchable_binary_message(_: &io::Error, _: &str) -> Option<String> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reports_a_permanent_executable_failure_for_each_platform_code() {
        let permanent = [
            (libc::ENOENT, "ENOENT: no such file or directory"),
            (libc::EACCES, "EACCES: permission denied"),
            (libc::ENOEXEC, "ENOEXEC: exec format error"),
            #[cfg(target_os = "linux")]
            (
                libc::ELIBBAD,
                "ELIBBAD: accessing a corrupted shared library",
            ),
            #[cfg(target_os = "macos")]
            (libc::EBADARCH, "EBADARCH: bad CPU type in executable"),
        ];
        for (errno, detail) in permanent {
            let error = classify_launch_error(
                io::Error::from_raw_os_error(errno).into(),
                Some("/work/agy"),
            );
            let error = error.downcast::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, Code::BINARY_NOT_FOUND);
            assert!(!error.retryable);
            assert_eq!(
                error.to_string(),
                format!(
                    "Cannot launch Antigravity CLI on this executor: {detail}, posix_spawn '/work/agy'"
                )
            );
        }
    }

    #[test]
    fn preserves_a_temporary_spawn_error_for_each_errno() {
        for errno in [libc::EAGAIN, libc::EMFILE, libc::ENOMEM, libc::ETXTBSY] {
            let error = classify_launch_error(
                io::Error::from_raw_os_error(errno).into(),
                Some("/work/agy"),
            );
            assert_eq!(
                error.downcast::<io::Error>().unwrap().raw_os_error(),
                Some(errno)
            );
        }
    }
}
