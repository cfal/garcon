use url::Url;

pub(crate) const CLOSE_WINDOW_REQUEST: &str = "garcon-host://close-window/";
pub(crate) const CHOOSER_REQUEST: &str = "garcon-host://switch-server/";
pub(crate) const RELOAD_REQUEST: &str = "garcon-host://reload-server/";
pub(crate) const READY_REQUEST: &str = "garcon-host://page-ready/";

fn is_dev_launcher_origin(url: &Url, dev_url: Option<&Url>) -> bool {
    tauri::is_dev() && dev_url.is_some_and(|dev| dev.origin() == url.origin())
}

pub(crate) fn is_reserved_launcher_origin(url: &Url, dev_url: Option<&Url>) -> bool {
    let local = matches!(url.scheme(), "tauri" | "ipc")
        || matches!(
            (url.scheme(), url.host_str()),
            ("http" | "https", Some("tauri.localhost" | "ipc.localhost"))
        );
    local || is_dev_launcher_origin(url, dev_url)
}

pub(crate) fn launcher_url_allowed(url: &Url, dev_url: Option<&Url>) -> bool {
    let local = matches!(
        (url.scheme(), url.host_str()),
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
    ) && url.port().is_none();
    (local || is_dev_launcher_origin(url, dev_url))
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/" | "/index.html")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_launcher_hosts_rejected_on_any_port() {
        for raw in ["tauri://other:900/", "ipc://other:901/"] {
            let url = Url::parse(raw).unwrap();
            assert!(is_reserved_launcher_origin(&url, None));
            assert!(!launcher_url_allowed(&url, None));
        }
        for scheme in ["http", "https"] {
            for host in ["tauri.localhost", "ipc.localhost"] {
                for port in ["", ":8080"] {
                    let url = Url::parse(&format!("{scheme}://{host}{port}/")).unwrap();
                    assert!(is_reserved_launcher_origin(&url, None));
                    assert_eq!(
                        launcher_url_allowed(&url, None),
                        host == "tauri.localhost" && port.is_empty()
                    );
                }
            }
        }
        let dev = Url::parse("http://localhost:5173/").unwrap();
        assert_eq!(
            is_reserved_launcher_origin(&dev.join("assets").unwrap(), Some(&dev)),
            tauri::is_dev()
        );
        for raw in [
            "https://tauri.app/",
            "https://ipc.example/",
            "http://localhost:5174/",
        ] {
            assert!(!is_reserved_launcher_origin(
                &Url::parse(raw).unwrap(),
                Some(&dev)
            ));
        }
    }

    #[test]
    fn accepts_only_the_local_launcher_routes() {
        for input in [
            "tauri://localhost",
            "tauri://localhost/",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(
                launcher_url_allowed(&Url::parse(input).unwrap(), None),
                "{input}"
            );
        }
        for input in [
            "https://elsewhere.test/",
            "tauri://localhost/other",
            "http://tauri.localhost:8000/",
            "https://user@tauri.localhost/",
        ] {
            assert!(
                !launcher_url_allowed(&Url::parse(input).unwrap(), None),
                "{input}"
            );
        }
    }

    #[test]
    fn configured_dev_origin_follows_tauri_mode_not_rust_profile() {
        let dev_url = Url::parse("http://127.0.0.1:1430/").unwrap();
        for path in ["/", "/index.html"] {
            let url = dev_url.join(path).unwrap();
            assert_eq!(
                launcher_url_allowed(&url, Some(&dev_url)),
                tauri::is_dev(),
                "{url}"
            );
            assert!(!launcher_url_allowed(&url, None));
        }
    }

    #[test]
    fn configured_dev_origin_keeps_launcher_confined() {
        let dev_url = Url::parse("http://127.0.0.1:1430/").unwrap();
        for input in [
            "http://127.0.0.1:1431/",
            "https://127.0.0.1:1430/",
            "http://localhost:1430/",
            "http://other.test:1430/",
            "http://127.0.0.1:1430/other",
            "http://user@127.0.0.1:1430/",
            "http://user:password@127.0.0.1:1430/",
        ] {
            assert!(
                !launcher_url_allowed(&Url::parse(input).unwrap(), Some(&dev_url)),
                "{input}"
            );
        }
    }
}
