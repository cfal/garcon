use std::{cell::OnceCell, collections::BTreeMap, error::Error, io, path::PathBuf, rc::Rc};

use garcon_agents_acp::{policy::AcpChildEnv, shutdown::AcpShutdown};
use garcon_agents_common::{
    environment::read_environment::read_environment, spawn_failure::unlaunchable_binary_reason,
    which::which_async,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode as Code},
    host::{AgentEnvironmentReader, AgentProxyReader, InheritProxy},
    resources::ExecutorResult,
};

pub(crate) const FX_AGENT_ID: &str = "fx";
pub(crate) const FX_BINARY_VARIABLE: &str = "GARCON_FX_BINARY";
const DEFAULT_BINARY: &str = "fx";
const AUTO_UPGRADE_VARIABLE: &str = "FX_AUTO_UPGRADE";

#[derive(Clone)]
pub(crate) struct FxConfig {
    pub(crate) proxy: Rc<dyn AgentProxyReader>,
    environment: Rc<dyn AgentEnvironmentReader>,
    shutdown: OnceCell<AcpShutdown>,
}

impl FxConfig {
    pub(crate) fn new(environment: Rc<dyn AgentEnvironmentReader>) -> Self {
        Self {
            proxy: Rc::new(InheritProxy),
            environment,
            shutdown: OnceCell::new(),
        }
    }

    pub(crate) fn attach(&self, shutdown: AcpShutdown) {
        let _ = self.shutdown.set(shutdown);
    }

    pub(crate) fn shutdown(&self) -> Option<&AcpShutdown> {
        self.shutdown.get()
    }

    pub(crate) async fn binary_async(&self) -> ExecutorResult<String> {
        Self::resolved_binary(which_async(self.binary_name()?).await)
    }

    fn binary_name(&self) -> ExecutorResult<String> {
        Ok(
            read_environment(self.environment.as_ref(), FX_BINARY_VARIABLE)?
                .unwrap_or_else(|| DEFAULT_BINARY.to_owned()),
        )
    }

    fn resolved_binary(path: Option<PathBuf>) -> ExecutorResult<String> {
        path.map(|path| path.to_string_lossy().into_owned())
            .ok_or_else(|| {
                integration_error(
                    Code::BINARY_NOT_FOUND,
                    "Vercel fx CLI not found on this executor. Install fx or set GARCON_FX_BINARY.",
                )
            })
    }
}

pub(crate) fn acp_args() -> Vec<String> {
    vec!["acp".into(), "--ask".into()]
}

pub(crate) fn child_environment(overrides: &BTreeMap<String, String>) -> AcpChildEnv {
    let mut env: AcpChildEnv = std::env::vars_os()
        .filter_map(|(name, value)| {
            Some((name.into_string().ok()?, Some(value.into_string().ok()?)))
        })
        .collect();
    env.extend(
        overrides
            .iter()
            .map(|(name, value)| (name.clone(), Some(value.clone()))),
    );
    env.insert(AUTO_UPGRADE_VARIABLE.into(), Some("0".into()));
    env
}

pub(crate) fn integration_error(code: Code, message: impl Into<String>) -> Box<dyn Error> {
    AgentIntegrationError::new(code, message, false, None).into()
}

pub(crate) fn launch_error(error: io::Error, binary: &str) -> Box<dyn Error> {
    let permanent = matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::IsADirectory
    ) || unlaunchable_binary_reason(&error).is_some();
    let code = if permanent {
        Code::BINARY_NOT_FOUND
    } else {
        Code::UNAVAILABLE
    };
    AgentIntegrationError::new(
        code,
        format!("Cannot launch the Vercel fx CLI at {binary} on this executor: {error}"),
        !permanent,
        None,
    )
    .into()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    use garcon_test_doubles::TestEnvironment;

    struct Unavailable(RefCell<Vec<String>>);

    impl AgentEnvironmentReader for Unavailable {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            self.0.borrow_mut().push(name.to_owned());
            Err("environment unavailable".into())
        }
    }

    fn missing<'a>(error: &'a (dyn Error + 'static)) -> &'a AgentIntegrationError {
        let error = error
            .downcast_ref::<AgentIntegrationError>()
            .filter(|error| error.code == Code::BINARY_NOT_FOUND && !error.retryable);
        assert!(error.is_some(), "{error:?}");
        error.unwrap()
    }

    #[test]
    fn resolves_an_explicit_binary_override_and_otherwise_names_fx() {
        let config = FxConfig::new(Rc::new(TestEnvironment::default()));
        assert_eq!(config.binary_name().unwrap(), "fx");
        let override_config = FxConfig::new(Rc::new(TestEnvironment::new([(
            FX_BINARY_VARIABLE,
            " \t/opt/fx/bin/fx\n",
        )])));
        assert_eq!(override_config.binary_name().unwrap(), "/opt/fx/bin/fx");
    }

    #[test]
    fn reports_a_failing_environment_reader_instead_of_guessing_a_binary() {
        let reader = Rc::new(Unavailable(RefCell::default()));
        let config = FxConfig::new(reader.clone());
        assert_eq!(
            config.binary_name().unwrap_err().to_string(),
            "environment unavailable"
        );
        assert_eq!(*reader.0.borrow(), [FX_BINARY_VARIABLE]);
    }

    #[tokio::test]
    async fn reports_a_missing_binary_as_a_permanent_unavailable_provider() {
        let config = FxConfig::new(Rc::new(TestEnvironment::new([(
            FX_BINARY_VARIABLE,
            "garcon-fx-missing-synthetic",
        )])));
        let error = config.binary_async().await.unwrap_err();
        assert_eq!(
            missing(error.as_ref()).message,
            "Vercel fx CLI not found on this executor. Install fx or set GARCON_FX_BINARY."
        );
    }

    #[test]
    fn inherits_the_executor_profile_and_keeps_auto_upgrade_off_for_garcon_children() {
        let overrides = BTreeMap::from([
            ("GARCON_SYNTHETIC".to_owned(), "kept".to_owned()),
            ("FX_AUTO_UPGRADE".to_owned(), "1".to_owned()),
        ]);
        let env = child_environment(&overrides);
        assert_eq!(env.get("GARCON_SYNTHETIC"), Some(&Some("kept".into())));
        assert_eq!(env.get("FX_AUTO_UPGRADE"), Some(&Some("0".into())));
        assert_eq!(
            child_environment(&BTreeMap::new()).get("FX_AUTO_UPGRADE"),
            Some(&Some("0".into()))
        );
    }

    #[test]
    fn temporary_launch_failures_do_not_mark_fx_as_missing() {
        for kind in [
            io::ErrorKind::WouldBlock,
            io::ErrorKind::OutOfMemory,
            io::ErrorKind::ExecutableFileBusy,
            io::ErrorKind::Other,
        ] {
            let error = launch_error(kind.into(), "fx");
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, Code::UNAVAILABLE);
            assert!(error.retryable);
        }
    }

    #[test]
    fn names_an_unlaunchable_binary_and_keeps_the_operating_system_reason() {
        let error = launch_error(
            io::Error::new(io::ErrorKind::PermissionDenied, "synthetic spawn failure"),
            "/synthetic/bin/fx",
        );
        assert_eq!(
            missing(error.as_ref()).message,
            "Cannot launch the Vercel fx CLI at /synthetic/bin/fx on this executor: synthetic spawn failure"
        );
    }
}
