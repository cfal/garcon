use garcon_base::log::Logger;

pub(crate) fn advertised_server_url(bind_address: &str, port: u16) -> String {
    let hostname = match bind_address {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        address => address,
    };
    listening_server_url(hostname, port)
}

fn listening_server_url(bind_address: &str, port: u16) -> String {
    if bind_address.contains(':') && !bind_address.starts_with('[') {
        format!("http://[{bind_address}]:{port}")
    } else {
        format!("http://{bind_address}:{port}")
    }
}

pub(crate) struct ServerListener<'a> {
    pub bind_address: &'a str,
    pub port: u16,
    pub auth_disabled: bool,
    pub base_path: Option<&'a str>,
}

pub(crate) fn log_server_ready(logger: &impl Logger, listener: ServerListener<'_>) {
    let base_path = listener.base_path.unwrap_or_default();
    logger.info(&format!(
        "Started at {}{base_path}",
        listening_server_url(listener.bind_address, listener.port)
    ));
    logger.info(if listener.auth_disabled {
        "Authentication: DISABLED"
    } else {
        "Authentication: ENABLED"
    });
    if listener.auth_disabled && !matches!(listener.bind_address, "127.0.0.1" | "localhost") {
        logger.warn("WARNING: authentication is disabled while bound to a non-localhost address.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_cases::{CaseError, replay, text};
    use serde_json::{Value, json};
    use std::cell::RefCell;

    #[test]
    fn server_runtime_cases_match() {
        let port = |function: &str, value: Option<&Value>| {
            value
                .and_then(Value::as_u64)
                .and_then(|port| u16::try_from(port).ok())
                .ok_or_else(|| CaseError::unhandled(function))
        };
        let stats = replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/server-runtime"),
            |function, args| match function {
                "listeningServerUrl" | "advertisedServerUrl" => {
                    let address = text(function, args.first())?
                        .ok_or_else(|| CaseError::unhandled(function))?;
                    let port = port(function, args.get(1))?;
                    Ok(json!(if function == "listeningServerUrl" {
                        listening_server_url(address, port)
                    } else {
                        advertised_server_url(address, port)
                    }))
                }
                _ => Err(CaseError::unhandled(function)),
            },
        );
        assert_eq!(stats.total, 7);
        assert_eq!(stats.passed, stats.total);
        assert_eq!(stats.with_wildcards, 0);
    }

    #[test]
    fn advertises_wildcard_listeners_through_loopback() {
        for address in ["0.0.0.0", "::", "[::]"] {
            assert_eq!(
                advertised_server_url(address, 8123),
                "http://127.0.0.1:8123"
            );
        }
    }

    #[test]
    fn reports_the_actual_listener_address() {
        assert_eq!(listening_server_url("0.0.0.0", 8123), "http://0.0.0.0:8123");
        assert_eq!(listening_server_url("::", 8123), "http://[::]:8123");
        assert_eq!(
            listening_server_url("localhost", 8123),
            "http://localhost:8123"
        );
    }

    #[test]
    fn reports_readiness_and_warns_only_for_unauthenticated_non_localhost_listeners() {
        #[derive(Default)]
        struct Log(RefCell<Vec<(bool, String)>>);
        impl Logger for Log {
            fn debug(&self, _: &str) {}
            fn info(&self, message: &str) {
                self.0.borrow_mut().push((false, message.to_owned()));
            }
            fn warn(&self, message: &str) {
                self.0.borrow_mut().push((true, message.to_owned()));
            }
            fn error(&self, _: &str) {}
        }
        for address in ["127.0.0.1", "localhost", "0.0.0.0", "::"] {
            for auth_disabled in [false, true] {
                let logger = Log::default();
                log_server_ready(
                    &logger,
                    ServerListener {
                        bind_address: address,
                        port: 4321,
                        auth_disabled,
                        base_path: Some("/fixture"),
                    },
                );
                let messages = logger.0.into_inner();
                assert_eq!(
                    messages[0],
                    (
                        false,
                        format!("Started at {}/fixture", listening_server_url(address, 4321))
                    )
                );
                let auth = if auth_disabled { "DISABLED" } else { "ENABLED" };
                assert_eq!(messages[1], (false, format!("Authentication: {auth}")));
                if auth_disabled && !matches!(address, "127.0.0.1" | "localhost") {
                    assert_eq!(&messages[2..], &[(true, "WARNING: authentication is disabled while bound to a non-localhost address.".to_owned())]);
                } else {
                    assert_eq!(messages.len(), 2);
                }
            }
        }
    }
}
