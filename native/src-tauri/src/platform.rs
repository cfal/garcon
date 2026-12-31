use crate::deployment::Deployment;
use url::Url;

#[cfg(any(desktop, target_os = "ios", test))]
pub(crate) const CLOSE_WINDOW_REQUEST: &str = "garcon-host://close-window/";
#[cfg(any(desktop, target_os = "ios", test))]
pub(crate) const CHOOSER_REQUEST: &str = "garcon-host://switch-server/";
#[cfg(any(desktop, target_os = "ios", test))]
pub(crate) const RELOAD_REQUEST: &str = "garcon-host://reload-server/";
#[cfg(any(desktop, target_os = "ios", test))]
pub(crate) const READY_REQUEST: &str = "garcon-host://page-ready/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionMode {
    Disabled,
    SingleWebview,
    Switcher,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SingleWebviewNavigation {
    Allow,
    ReturnToChooser,
    Reload,
    Ready,
    PromptExternal,
    Deny,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeScriptPlan {
    Current,
    Replace(usize),
    Missing,
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn plan_bridge_script_refresh<S: AsRef<str>>(
    sources: &[S],
    expected: &str,
    stale: &str,
) -> BridgeScriptPlan {
    if sources.iter().any(|source| source.as_ref() == expected) {
        return BridgeScriptPlan::Current;
    }
    match sources.iter().position(|source| source.as_ref() == stale) {
        Some(index) => BridgeScriptPlan::Replace(index),
        None => BridgeScriptPlan::Missing,
    }
}

pub(crate) fn connection_mode(target_os: &str) -> ConnectionMode {
    match target_os {
        "ios" => ConnectionMode::SingleWebview,
        "linux" | "windows" | "macos" => ConnectionMode::Switcher,
        _ => ConnectionMode::Disabled,
    }
}

#[cfg(any(not(target_os = "ios"), test))]
pub(crate) fn main_navigation_allowed(
    mode: ConnectionMode,
    active: Option<&Deployment>,
    url: &Url,
    dev_url: Option<&Url>,
) -> bool {
    if mode == ConnectionMode::SingleWebview
        && let Some(active) = active
    {
        return active.allows(url);
    }
    launcher_url_allowed(url, dev_url)
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn single_webview_navigation(
    active: Option<&Deployment>,
    chooser_return_pending: bool,
    attempt_pending: bool,
    url: &Url,
    dev_url: Option<&Url>,
) -> SingleWebviewNavigation {
    if is_reserved_launcher_origin(url, dev_url) {
        return if (active.is_none() || chooser_return_pending || attempt_pending)
            && launcher_url_allowed(url, dev_url)
        {
            SingleWebviewNavigation::Allow
        } else {
            SingleWebviewNavigation::Deny
        };
    }
    let Some(active) = active else {
        return SingleWebviewNavigation::Deny;
    };
    match url.as_str() {
        CLOSE_WINDOW_REQUEST => return SingleWebviewNavigation::Deny,
        CHOOSER_REQUEST => return SingleWebviewNavigation::ReturnToChooser,
        RELOAD_REQUEST => return SingleWebviewNavigation::Reload,
        READY_REQUEST => return SingleWebviewNavigation::Ready,
        _ => {}
    }
    if active.allows(url) {
        SingleWebviewNavigation::Allow
    } else if crate::external_links::destination(active, active.url().as_str(), url.as_str())
        .is_some()
    {
        SingleWebviewNavigation::PromptExternal
    } else {
        SingleWebviewNavigation::Deny
    }
}

#[cfg(any(desktop, target_os = "ios", test))]
pub(crate) fn is_reserved_launcher_origin(url: &Url, dev_url: Option<&Url>) -> bool {
    let local = matches!(url.scheme(), "tauri" | "ipc")
        || matches!(
            (url.scheme(), url.host_str()),
            ("http" | "https", Some("tauri.localhost" | "ipc.localhost"))
        );
    let dev = tauri::is_dev() && dev_url.is_some_and(|dev| dev.origin() == url.origin());
    local || dev
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn is_local_launcher_url(url: &Url, dev_url: Option<&Url>) -> bool {
    launcher_url_allowed(url, dev_url)
}

fn launcher_url_allowed(url: &Url, dev_url: Option<&Url>) -> bool {
    let local = matches!(
        (url.scheme(), url.host_str()),
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
    ) && url.port().is_none();
    let dev = tauri::is_dev() && dev_url.is_some_and(|dev| dev.origin() == url.origin());
    (local || dev)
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

    fn bridge(hardware: bool) -> String {
        format!(
            "{}({});",
            include_str!("../../shared/bridge/bridge.js"),
            serde_json::json!({
                "platform": "ios",
                "canCloseWindow": true,
                "hardwareKeyboardConnected": hardware,
                "launcherOrigin": null
            })
        )
    }

    #[test]
    fn refresh_targets_only_the_exact_stale_bridge_in_both_directions() {
        let reader = "window.__GARCON_NATIVE__?.keyboard.environment();";
        for hardware in [true, false] {
            let expected = bridge(hardware);
            let stale = bridge(!hardware);
            assert_eq!(
                plan_bridge_script_refresh(&[reader, &stale, "after()"], &expected, &stale),
                BridgeScriptPlan::Replace(1)
            );
        }
    }

    #[test]
    fn current_bridge_takes_priority_over_an_earlier_stale_bridge() {
        let expected = bridge(true);
        let stale = bridge(false);
        assert_eq!(
            plan_bridge_script_refresh(&[&stale, &expected], &expected, &stale),
            BridgeScriptPlan::Current
        );
    }

    #[test]
    fn bridge_reader_alone_does_not_trigger_replacement() {
        let sources = ["window.__GARCON_NATIVE__?.keyboard.environment();"];
        assert_eq!(
            plan_bridge_script_refresh(&sources, &bridge(true), &bridge(false)),
            BridgeScriptPlan::Missing
        );
    }

    #[test]
    fn preserves_ios_connections_without_enabling_android_or_mobile_switching() {
        assert_eq!(connection_mode("ios"), ConnectionMode::SingleWebview);
        assert_eq!(connection_mode("android"), ConnectionMode::Disabled);
        assert_eq!(connection_mode("unknown"), ConnectionMode::Disabled);
        for platform in ["linux", "windows", "macos"] {
            assert_eq!(connection_mode(platform), ConnectionMode::Switcher);
        }
    }

    #[test]
    fn ios_main_changes_from_local_launcher_to_the_confined_deployment() {
        let mode = connection_mode("ios");
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        let launcher = Url::parse("tauri://localhost/").unwrap();
        assert!(main_navigation_allowed(mode, None, &launcher, None));
        assert!(!main_navigation_allowed(mode, None, deployment.url(), None));
        assert!(main_navigation_allowed(
            mode,
            Some(&deployment),
            deployment.url(),
            None
        ));
        for destination in [
            "tauri://localhost/",
            "https://synthetic.test/other/",
            "https://other.test/mount/",
        ] {
            assert!(!main_navigation_allowed(
                mode,
                Some(&deployment),
                &Url::parse(destination).unwrap(),
                None
            ));
        }
    }

    #[test]
    fn desktop_and_disabled_main_never_admit_remote_content() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for mode in [ConnectionMode::Switcher, ConnectionMode::Disabled] {
            assert!(!main_navigation_allowed(
                mode,
                Some(&deployment),
                deployment.url(),
                None
            ));
            assert!(main_navigation_allowed(
                mode,
                Some(&deployment),
                &Url::parse("tauri://localhost/").unwrap(),
                None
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
                is_local_launcher_url(&Url::parse(input).unwrap(), None),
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
                !is_local_launcher_url(&Url::parse(input).unwrap(), None),
                "{input}"
            );
        }
    }

    #[test]
    fn configured_dev_origin_follows_tauri_mode_not_rust_profile() {
        let dev_url = Url::parse("http://127.0.0.1:1430/").unwrap();
        for mode in [
            ConnectionMode::Switcher,
            ConnectionMode::SingleWebview,
            ConnectionMode::Disabled,
        ] {
            for path in ["/", "/index.html"] {
                let url = dev_url.join(path).unwrap();
                assert_eq!(
                    main_navigation_allowed(mode, None, &url, Some(&dev_url)),
                    tauri::is_dev(),
                    "{mode:?}: {url}"
                );
                assert!(!main_navigation_allowed(mode, None, &url, None));
            }
        }
    }

    #[test]
    fn configured_dev_origin_keeps_launcher_and_ios_navigation_confined() {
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
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        assert!(!main_navigation_allowed(
            ConnectionMode::SingleWebview,
            Some(&deployment),
            &dev_url,
            Some(&dev_url)
        ));
        assert!(main_navigation_allowed(
            ConnectionMode::SingleWebview,
            Some(&deployment),
            deployment.url(),
            Some(&dev_url)
        ));
    }

    #[test]
    fn ios_sentinels_are_requests_only_while_a_deployment_is_active() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for (request, expected) in [
            (CLOSE_WINDOW_REQUEST, SingleWebviewNavigation::Deny),
            (CHOOSER_REQUEST, SingleWebviewNavigation::ReturnToChooser),
            (RELOAD_REQUEST, SingleWebviewNavigation::Reload),
            (READY_REQUEST, SingleWebviewNavigation::Ready),
        ] {
            let url = Url::parse(request).unwrap();
            assert_eq!(
                single_webview_navigation(Some(&deployment), false, false, &url, None),
                expected
            );
            assert_eq!(
                single_webview_navigation(None, false, false, &url, None),
                SingleWebviewNavigation::Deny
            );
        }
        assert_eq!(
            single_webview_navigation(
                Some(&deployment),
                false,
                false,
                &Url::parse("garcon-host://switch-server/?other=1").unwrap(),
                None,
            ),
            SingleWebviewNavigation::Deny
        );
    }

    #[test]
    fn ios_external_policy_admits_only_web_urls_outside_an_active_deployment() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for input in [
            "https://outside.test/guide?q=hello#section",
            "http://outside.test:8080/guide",
        ] {
            let url = Url::parse(input).unwrap();
            assert_eq!(
                single_webview_navigation(Some(&deployment), false, false, &url, None),
                SingleWebviewNavigation::PromptExternal,
                "{input}"
            );
            assert_eq!(
                single_webview_navigation(None, false, false, &url, None),
                SingleWebviewNavigation::Deny,
                "{input}"
            );
        }
        assert_eq!(
            single_webview_navigation(
                Some(&deployment),
                false,
                false,
                &Url::parse("https://synthetic.test/mount/chat/1").unwrap(),
                None,
            ),
            SingleWebviewNavigation::Allow
        );
        for input in [
            "javascript:alert(1)",
            "data:text/html,test",
            "file:///etc/passwd",
            "mailto:user@outside.test",
            "ftp://outside.test/file",
            "https://user@outside.test/",
            "https://user:password@outside.test/",
        ] {
            assert_eq!(
                single_webview_navigation(
                    Some(&deployment),
                    false,
                    false,
                    &Url::parse(input).unwrap(),
                    None,
                ),
                SingleWebviewNavigation::Deny,
                "{input}"
            );
        }
    }

    #[test]
    fn ios_external_policy_rejects_sibling_mounts_auth_and_ambiguous_destinations() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for input in [
            "https://synthetic.test/other/",
            "https://auth.openai.com/codex/device",
            "https://claude.ai/oauth/authorize",
            "https://outside.test/login",
            "https://outside.test/?client_id=synthetic",
            "https://outside.test/%2fother",
            "https://outside.test//path",
        ] {
            assert_eq!(
                single_webview_navigation(
                    Some(&deployment),
                    false,
                    false,
                    &Url::parse(input).unwrap(),
                    None,
                ),
                SingleWebviewNavigation::Deny,
                "{input}"
            );
        }
        let overlong = format!("https://outside.test/{}", "a".repeat(8192));
        assert_eq!(
            single_webview_navigation(
                Some(&deployment),
                false,
                false,
                &Url::parse(&overlong).unwrap(),
                None,
            ),
            SingleWebviewNavigation::Deny
        );
    }

    #[test]
    fn ios_launcher_origins_never_open_as_external_links() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for input in [
            "tauri://localhost/",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert_eq!(
                single_webview_navigation(
                    Some(&deployment),
                    false,
                    false,
                    &Url::parse(input).unwrap(),
                    None,
                ),
                SingleWebviewNavigation::Deny,
                "{input}"
            );
        }
        for input in ["tauri://localhost/help", "https://tauri.localhost/help"] {
            for active in [None, Some(&deployment)] {
                assert_eq!(
                    single_webview_navigation(
                        active,
                        true,
                        false,
                        &Url::parse(input).unwrap(),
                        None,
                    ),
                    SingleWebviewNavigation::Deny,
                    "{input}"
                );
            }
        }
        assert_eq!(
            single_webview_navigation(
                Some(&deployment),
                true,
                false,
                &Url::parse("tauri://localhost/").unwrap(),
                None,
            ),
            SingleWebviewNavigation::Allow
        );
        let dev_url = Url::parse("http://127.0.0.1:1430/").unwrap();
        assert_eq!(
            single_webview_navigation(Some(&deployment), false, false, &dev_url, Some(&dev_url)),
            if tauri::is_dev() {
                SingleWebviewNavigation::Deny
            } else {
                SingleWebviewNavigation::PromptExternal
            }
        );
        let dev_help = dev_url.join("help").unwrap();
        assert_eq!(
            single_webview_navigation(Some(&deployment), true, false, &dev_help, Some(&dev_url),),
            if tauri::is_dev() {
                SingleWebviewNavigation::Deny
            } else {
                SingleWebviewNavigation::PromptExternal
            }
        );
        assert_eq!(
            single_webview_navigation(None, false, false, &dev_url, Some(&dev_url)),
            if tauri::is_dev() {
                SingleWebviewNavigation::Allow
            } else {
                SingleWebviewNavigation::Deny
            }
        );
    }

    #[test]
    fn ios_pending_attempt_allows_launcher_roots_but_not_reserved_paths() {
        let deployment = Deployment::parse("https://synthetic.test/mount/").unwrap();
        for input in ["tauri://localhost/", "https://tauri.localhost/index.html"] {
            let url = Url::parse(input).unwrap();
            assert_eq!(
                single_webview_navigation(Some(&deployment), false, true, &url, None),
                SingleWebviewNavigation::Allow
            );
            assert_eq!(
                single_webview_navigation(Some(&deployment), false, false, &url, None),
                SingleWebviewNavigation::Deny
            );
        }
        for input in ["tauri://localhost/help", "https://tauri.localhost/help"] {
            assert_eq!(
                single_webview_navigation(
                    Some(&deployment),
                    false,
                    true,
                    &Url::parse(input).unwrap(),
                    None,
                ),
                SingleWebviewNavigation::Deny
            );
        }
    }
}
