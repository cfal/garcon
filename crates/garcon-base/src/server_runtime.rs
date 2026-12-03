//! Listener URLs and controller readiness logging.

use garcon_js::number_to_string;

use crate::log::Logger;

pub fn advertised_server_url(bind_address: &str, port: f64) -> String {
    let hostname = match bind_address {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        address => address,
    };
    listening_server_url(hostname, port)
}

pub fn listening_server_url(bind_address: &str, port: f64) -> String {
    let port = number_to_string(port);
    if bind_address.contains(':') && !bind_address.starts_with('[') {
        format!("http://[{bind_address}]:{port}")
    } else {
        format!("http://{bind_address}:{port}")
    }
}

pub struct ServerListener<'a> {
    pub bind_address: &'a str,
    pub port: f64,
    pub auth_disabled: bool,
    pub base_path: Option<&'a str>,
}

pub fn log_server_ready(logger: &impl Logger, listener: ServerListener<'_>) {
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
    use std::cell::RefCell;

    #[test]
    fn advertises_wildcard_listeners_through_loopback() {
        for address in ["0.0.0.0", "::", "[::]"] {
            assert_eq!(
                advertised_server_url(address, 8123.0),
                "http://127.0.0.1:8123"
            );
        }
    }

    #[test]
    fn reports_the_actual_listener_address() {
        assert_eq!(
            listening_server_url("0.0.0.0", 8123.0),
            "http://0.0.0.0:8123"
        );
        assert_eq!(listening_server_url("::", 8123.0), "http://[::]:8123");
        assert_eq!(
            listening_server_url("localhost", 8123.0),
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
                        port: 4321.0,
                        auth_disabled,
                        base_path: Some("/fixture"),
                    },
                );
                let messages = logger.0.into_inner();
                assert_eq!(
                    messages[0],
                    (
                        false,
                        format!(
                            "Started at {}/fixture",
                            listening_server_url(address, 4321.0)
                        )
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
