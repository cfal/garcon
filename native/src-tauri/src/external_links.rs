use crate::deployment::Deployment;
use std::time::{Duration, Instant};
use url::Url;

pub(crate) const MAX_EXTERNAL_URL_BYTES: usize = 8192;
pub(crate) const LAUNCH_GATE_MS: u64 = 1000;

pub(crate) fn destination(deployment: &Deployment, source: &str, target: &str) -> Option<Url> {
    let source = Url::parse(source).ok()?;
    if !deployment.allows(&source)
        || target.len() > MAX_EXTERNAL_URL_BYTES
        || target.contains('\\')
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(target).ok()?;
    if url.as_str() != target
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.origin() == deployment.url().origin()
        || url.path().contains('%')
        || url.path().contains("//")
        || is_auth_url(&url)
    {
        return None;
    }
    Some(url)
}

fn page_destination(
    host: &crate::switcher::Switcher,
    window_id: u64,
    source: &str,
    target: &str,
) -> Option<Url> {
    let window = host.windows.get(&window_id)?;
    destination(&window.deployment, source, target)
}

fn is_auth_url(url: &Url) -> bool {
    let auth_segment = |part: &str| {
        matches!(
            part.to_ascii_lowercase().as_str(),
            "auth"
                | "oauth"
                | "oauth2"
                | "authorize"
                | "authorization"
                | "login"
                | "signin"
                | "sign-in"
                | "callback"
                | "device"
                | "device-code"
        )
    };
    url.host_str().is_some_and(|host| {
        host.split('.')
            .any(|part| auth_segment(part) || part == "accounts")
    }) || url
        .path_segments()
        .is_some_and(|mut parts| parts.any(auth_segment))
        || url.query_pairs().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "client_id"
                    | "redirect_uri"
                    | "redirect_url"
                    | "response_type"
                    | "code"
                    | "state"
                    | "token"
                    | "access_token"
                    | "id_token"
                    | "device_code"
                    | "user_code"
                    | "code_challenge"
                    | "code_verifier"
            )
        })
        || url
            .fragment()
            .is_some_and(|fragment| fragment.contains('='))
}

#[derive(Default)]
pub(crate) struct LaunchGate(Option<Instant>);

impl LaunchGate {
    pub(crate) fn admit(&mut self, now: Instant) -> bool {
        if self.0.is_some_and(|previous| {
            now.duration_since(previous) < Duration::from_millis(LAUNCH_GATE_MS)
        }) {
            return false;
        }
        self.0 = Some(now);
        true
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn install(window: &tauri::WebviewWindow, window_id: u64) -> tauri::Result<()> {
    use gtk::prelude::*;
    use std::cell::RefCell;
    use tauri::Manager;
    use webkit2gtk::{
        NavigationPolicyDecision, NavigationPolicyDecisionExt, NavigationType, PolicyDecisionExt,
        PolicyDecisionType, URIRequestExt, WebViewExt,
    };

    let handle = window.app_handle().clone();
    window.with_webview(move |platform| {
        let gate = RefCell::new(LaunchGate::default());
        platform.inner().connect_decide_policy(move |view, decision, kind| {
            if kind != PolicyDecisionType::NewWindowAction {
                return false;
            }
            decision.ignore();
            let Some(mut action) = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|policy| policy.navigation_action())
            else {
                return true;
            };
            if action.navigation_type() != NavigationType::LinkClicked
                || !action.is_user_gesture()
                || action.is_redirect()
            {
                return true;
            }
            let Some(request) = action.request() else { return true };
            if request.http_method().as_deref() != Some("GET") {
                return true;
            }
            let (Some(source), Some(target)) = (view.uri(), request.uri()) else { return true };
            let host = handle.state::<crate::host::Host>();
            let Ok(host) = host.lock() else { return true };
            let Some(url) = page_destination(&host, window_id, &source, &target) else { return true };
            drop(host);
            if !gate.borrow_mut().admit(Instant::now()) {
                return true;
            }
            let parent = view.toplevel().and_then(|widget| widget.downcast::<gtk::Window>().ok());
            if gtk::show_uri_on_window(parent.as_ref(), url.as_str(), gtk::current_event_time()).is_err() {
                let dialog = gtk::MessageDialog::new(
                    parent.as_ref(),
                    gtk::DialogFlags::DESTROY_WITH_PARENT,
                    gtk::MessageType::Error,
                    gtk::ButtonsType::Close,
                    "Unable to open the browser. Check the system's default HTTP/HTTPS application.",
                );
                dialog.set_title("Garcon");
                dialog.connect_response(|dialog, _| dialog.close());
                dialog.show();
            }
            true
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(source: &str, target: &str) -> bool {
        let deployment = Deployment::parse("https://selected.test/garcon/").unwrap();
        destination(&deployment, source, target).is_some()
    }

    const SOURCE: &str = "https://selected.test/garcon/chat/synthetic";

    #[test]
    fn fences_external_links_by_window_identity_not_chooser_generation() {
        let mut host = crate::switcher::Switcher::new(Err("Synthetic settings".into()));
        host.windows.insert(
            2,
            crate::switcher::ServerWindow {
                deployment: Deployment::parse("https://selected.test/garcon/").unwrap(),
                name: None,
                titlebar_hidden: false,
            },
        );
        let target = "https://external.example.test/guide";
        assert!(page_destination(&host, 2, SOURCE, target).is_some());
        assert!(page_destination(&host, 1, SOURCE, target).is_none());
        host.attempt = Some(crate::connection::ConnectionAttempt::new(
            4,
            crate::connection::ConnectionTarget {
                server: host.windows[&2].clone(),
                url: host.windows[&2].deployment.url().clone(),
                placement: None,
            },
            None,
        ));
        host.generation += 1;
        assert!(page_destination(&host, 2, SOURCE, target).is_some());
        host.attempt = None;
        let window = host.windows.remove(&2).unwrap();
        host.windows.insert(3, window);
        assert!(page_destination(&host, 2, SOURCE, target).is_none());
        assert!(page_destination(&host, 3, SOURCE, target).is_some());
    }

    #[test]
    fn rejects_launcher_and_stale_or_out_of_mount_sources() {
        for source in [
            "tauri://localhost/",
            "https://previous.test/garcon/",
            "https://selected.test/other/",
            "https://user@selected.test/garcon/",
            "https://selected.test/garcon/%2fother",
            "invalid",
        ] {
            assert!(!accepts(source, "https://example.test/"), "{source}");
        }
    }
}
