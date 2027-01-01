use crate::platform::{CHOOSER_REQUEST, CLOSE_WINDOW_REQUEST, READY_REQUEST, RELOAD_REQUEST};
use crate::switcher::window_label;
use crate::{
    deployment::Deployment,
    switcher::{ServerChoices, Switcher},
};
use std::sync::{Mutex, MutexGuard};
use tauri::{Manager, WebviewWindow};

pub(crate) type Host = Mutex<Switcher>;

pub(crate) fn locked(host: &Host) -> Result<MutexGuard<'_, Switcher>, String> {
    host.lock()
        .map_err(|_| "Server settings are unavailable.".into())
}

fn dispatch_chooser_request(host: &Host, source: Option<u64>, dispatch: impl FnOnce(bool)) {
    let presentation = host
        .lock()
        .ok()
        .and_then(|mut host| host.request_chooser(source));
    if let Some(opened) = presentation {
        dispatch(opened);
    }
}

fn launcher(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the host chooser can open servers.".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn server_choices(
    window: WebviewWindow,
    host: tauri::State<'_, Host>,
) -> Result<ServerChoices, String> {
    launcher(&window)?;
    locked(host.inner())?.choices()
}

#[tauri::command]
pub(crate) fn remove_recent(
    url: String,
    generation: u64,
    window: WebviewWindow,
    host: tauri::State<'_, Host>,
) -> Result<(), String> {
    launcher(&window)?;
    let mut host = locked(host.inner())?;
    host.check_generation(generation)?;
    host.selection
        .as_mut()
        .map_err(|error| error.clone())?
        .remove_recent(&url)?;
    Ok(())
}

#[tauri::command]
pub(crate) fn cancel_chooser(
    generation: u64,
    window: WebviewWindow,
    host: tauri::State<'_, Host>,
) -> Result<(), String> {
    launcher(&window)?;
    let target = locked(host.inner())?.cancel_chooser(generation)?;
    window.hide().map_err(|_| "Unable to close the chooser.")?;
    if let Some(remote) = window
        .app_handle()
        .get_webview_window(&window_label(target))
    {
        let _ = remote.unminimize();
        let _ = remote.set_focus();
    }
    Ok(())
}

fn begin_desktop(
    host: &Host,
    generation: u64,
    deployment: Deployment,
    name: Option<String>,
    dev_url: Option<&url::Url>,
) -> Result<u64, String> {
    if crate::platform::is_reserved_launcher_origin(deployment.url(), dev_url) {
        return Err("The selected URL is reserved for the Garcon launcher.".into());
    }
    locked(host)?.begin(generation, deployment, name)
}

#[tauri::command]
pub(crate) async fn connect_server(
    url: String,
    name: Option<String>,
    generation: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    let deployment = Deployment::parse(&url)?;
    let id = begin_desktop(
        app.state::<Host>().inner(),
        generation,
        deployment,
        name,
        app.config().build.dev_url.as_ref(),
    )?;
    crate::loading::refresh(&app);
    crate::loading::start(&app, id);
    Ok(())
}

#[tauri::command]
pub(crate) fn retry_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    crate::loading::retry(&app, id)
}

#[tauri::command]
pub(crate) fn cancel_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    crate::loading::cancel(&app, id)
}

#[tauri::command]
pub(crate) fn show_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    crate::loading::show(&app, id)
}

fn request_reload(app: &tauri::AppHandle, source: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let capture = (|| -> Option<u64> {
            let server = {
                let binding = handle.state::<Host>();
                let host = locked(binding.inner()).ok()?;
                let server = host.windows.get(&source)?;
                server.clone()
            };
            let window = handle.get_webview_window(&window_label(source))?;
            let target = crate::connection::ConnectionTarget {
                server,
                url: window.url().ok()?,
                placement: Some(crate::connection::WindowPlacement {
                    size: window.inner_size().ok()?,
                    position: window.outer_position().ok(),
                    maximized: window.is_maximized().unwrap_or(false),
                }),
            };
            locked(handle.state::<Host>().inner())
                .ok()?
                .begin_reload(source, target)
        })();
        match capture {
            Some(id) => {
                if present_chooser(&handle, true).is_err() {
                    let _ = crate::loading::cancel(&handle, id);
                    return;
                }
                crate::loading::start(&handle, id);
            }
            None => request_host_chooser(&handle, Some(source)),
        }
    });
}

pub(crate) fn open_remote(app: &tauri::AppHandle, id: u64) -> Result<(), String> {
    let target = locked(app.state::<Host>().inner())?
        .attempt(id)?
        .target
        .clone();
    let server = target.server;
    let title = server.title();
    let navigation_app = app.clone();
    let window = tauri::WebviewWindowBuilder::new(
        app,
        window_label(id),
        tauri::WebviewUrl::External(target.url),
    )
    .title(&title)
    .inner_size(1200.0, 800.0)
    .visible(false)
    .focused(cfg!(target_os = "linux"))
    .background_color(tauri::window::Color(244, 246, 249, 255))
    .decorations(!server.titlebar_hidden)
    .disable_drag_drop_handler()
    .initialization_script(format!(
        "{}({});",
        include_str!("../../shared/bridge/bridge.js"),
        serde_json::json!({
            "platform": "desktop",
            "titlebarHidden": server.titlebar_hidden,
            "canCloseWindow": true
        })
    ))
    .on_navigation(move |destination| {
        if destination.as_str() == CLOSE_WINDOW_REQUEST {
            if navigation_app
                .state::<Host>()
                .lock()
                .is_ok_and(|host| host.is_live_window(id))
                && let Some(window) = navigation_app.get_webview_window(&window_label(id))
            {
                let _ = window.close();
            }
            return false;
        }
        if destination.as_str() == READY_REQUEST {
            crate::loading::ready(&navigation_app, id);
            return false;
        }
        if destination.as_str() == RELOAD_REQUEST {
            request_reload(&navigation_app, id);
            return false;
        }
        if let Some(hidden) = crate::chrome::requested_titlebar_hidden(destination) {
            request_titlebar_visibility(&navigation_app, id, hidden);
            return false;
        }
        let host = navigation_app.state::<Host>();
        if destination.as_str() == CHOOSER_REQUEST {
            request_host_chooser(&navigation_app, Some(id));
            return false;
        }
        host.lock()
            .is_ok_and(|host| host.allows_navigation(id, destination))
    })
    .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
    .on_page_load(move |window, payload| {
        if payload.event() == tauri::webview::PageLoadEvent::Started {
            crate::loading::document_started(window.app_handle(), id);
        }
        if payload.event() != tauri::webview::PageLoadEvent::Finished {
            return;
        }
        let snapshot = window
            .app_handle()
            .state::<Host>()
            .lock()
            .ok()
            .and_then(|host| {
                host.windows
                    .get(&id)
                    .map(|server| crate::chrome::TitlebarSnapshot {
                        hidden: server.titlebar_hidden,
                        failed: false,
                    })
            });
        if let Some(snapshot) = snapshot {
            let _ = crate::chrome::publish_titlebar_snapshot(&window, snapshot);
        }
    })
    .build()
    .map_err(|_| "Unable to open the server page. Choose another server or retry.")?;
    if locked(app.state::<Host>().inner())?.attempt(id).is_err() {
        crate::loading::destroy(app, id);
        return Ok(());
    }
    let handle = app.clone();
    #[cfg(not(target_os = "macos"))]
    let closing_window = window.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Focused(true) => {
            if let Ok(mut host) = handle.state::<Host>().lock()
                && host.windows.contains_key(&id)
            {
                host.focused_window = Some(id);
            }
        }
        tauri::WindowEvent::CloseRequested { .. } => {
            #[cfg(not(target_os = "macos"))]
            let _ = closing_window.remove_menu();
        }
        tauri::WindowEvent::Destroyed => {
            let (show, was_open, loading) = {
                let binding = handle.state::<Host>();
                let Ok(mut host) = binding.lock() else { return };
                let was_open = host.chooser_open;
                (host.retire(id), was_open, host.attempt.is_some())
            };
            if show && !was_open {
                let _ = present_chooser(&handle, true);
            } else {
                if show {
                    let _ = present_chooser(&handle, false);
                }
                if show || loading {
                    crate::loading::refresh(&handle);
                }
            }
        }
        _ => {}
    });
    #[cfg(target_os = "linux")]
    crate::external_links::install(&window, id)
        .map_err(|_| "Unable to install native link handling. Choose another server or retry.")?;
    let handle = app.clone();
    crate::chrome::prepare(&window, move |result| {
        crate::loading::prepared(&handle, id, result)
    })
    .map_err(|_| "Unable to prepare the server window. Retry or choose another server.")?;
    Ok(())
}

fn request_titlebar_visibility(app: &tauri::AppHandle, id: u64, hidden: bool) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let current = handle
            .state::<Host>()
            .lock()
            .is_ok_and(|host| host.windows.contains_key(&id));
        if !current {
            return;
        }
        let Some(window) = handle.get_webview_window(&window_label(id)) else {
            return;
        };
        let failed = window.set_decorations(!hidden).is_err();
        let snapshot = {
            let host = handle.state::<Host>();
            let Ok(mut host) = host.lock() else { return };
            let Some(server) = host.windows.get_mut(&id) else {
                return;
            };
            if !failed {
                server.titlebar_hidden = hidden;
            }
            crate::chrome::TitlebarSnapshot {
                hidden: server.titlebar_hidden,
                failed,
            }
        };
        let _ = crate::chrome::publish_titlebar_snapshot(&window, snapshot);
    });
}

fn present_chooser(app: &tauri::AppHandle, opened: bool) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        window.unminimize()?;
        crate::chrome::present(&window)?;
        if opened {
            window.eval("window.dispatchEvent(new Event('garcon-chooser-open'))")?;
        }
    }
    Ok(())
}

pub(crate) fn request_host_chooser(app: &tauri::AppHandle, source: Option<u64>) {
    dispatch_chooser_request(app.state::<Host>().inner(), source, |opened| {
        let _ = present_chooser(app, opened);
    });
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn install_menu(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
    let switch = MenuItem::with_id(app, "switch-server", "Open server...", true, None::<&str>)?;
    let quit = PredefinedMenuItem::quit(app, None)?;
    let server = Submenu::with_items(
        app,
        if cfg!(target_os = "macos") {
            "Garcon"
        } else {
            "Server"
        },
        true,
        &[&switch, &quit],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    app.set_menu(Menu::with_items(app, &[&server, &edit])?)?;
    app.on_menu_event(|app, event| {
        if event.id().as_ref() != "switch-server" {
            return;
        }
        let source = app
            .state::<Host>()
            .lock()
            .ok()
            .and_then(|host| host.focused_window);
        request_host_chooser(app, source);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switcher::ServerWindow;

    #[test]
    fn chooser_dispatch_releases_its_lock_before_synchronous_presentation() {
        let mut switcher = Switcher::new(Err("Synthetic settings".into()));
        switcher.chooser_open = false;
        switcher.windows.insert(
            3,
            ServerWindow {
                deployment: Deployment::parse("https://synthetic.test/").unwrap(),
                name: None,
                titlebar_hidden: false,
            },
        );
        let host = Mutex::new(switcher);
        let mut presented = 0;
        dispatch_chooser_request(&host, Some(3), |opened| {
            let current = host.try_lock().expect("presentation must not deadlock");
            assert!(current.chooser_open);
            assert!(opened);
            presented += 1;
        });
        dispatch_chooser_request(&host, Some(3), |opened| {
            let current = host.try_lock().expect("presentation must not deadlock");
            assert_eq!(current.chooser_source, Some(3));
            assert!(!opened);
            presented += 1;
        });
        dispatch_chooser_request(&host, Some(2), |_| panic!("unknown page"));
        host.lock().unwrap().chooser_open = false;
        dispatch_chooser_request(&host, None, |opened| {
            let current = host.try_lock().unwrap();
            assert_eq!(current.chooser_source, None);
            assert!(opened);
            presented += 1;
        });
        assert_eq!(presented, 3);
    }

    #[test]
    fn sibling_requests_present_the_current_attempt_without_retargeting_it() {
        let server = ServerWindow {
            deployment: Deployment::parse("https://synthetic.test/").unwrap(),
            name: Some("Original".into()),
            titlebar_hidden: false,
        };
        let mut switcher = Switcher::new(Err("Synthetic settings".into()));
        switcher.windows.insert(3, server.clone());
        switcher.windows.insert(7, server.clone());
        switcher.windows.insert(8, server.clone());
        switcher.chooser_source = Some(3);
        switcher.generation = 9;
        switcher.attempt = Some(crate::connection::ConnectionAttempt::new(
            8,
            crate::connection::ConnectionTarget {
                url: server.deployment.url().clone(),
                server,
                placement: None,
            },
            Some(3),
        ));
        assert!(switcher.is_live_window(7));
        assert!(!switcher.is_live_window(8));
        assert!(!switcher.is_live_window(99));
        let host = Mutex::new(switcher);
        for _ in 0..2 {
            let mut presented = false;
            dispatch_chooser_request(&host, Some(7), |opened| {
                let current = host.try_lock().expect("presentation must not deadlock");
                assert_eq!(current.generation, 9);
                assert_eq!(current.chooser_source, Some(3));
                assert_eq!(current.attempt(8).unwrap().source, Some(3));
                assert!(!opened);
                presented = true;
            });
            assert!(presented);
        }
        dispatch_chooser_request(&host, Some(99), |_| panic!("unknown page"));
    }

    #[test]
    fn desktop_reserved_origin_preserves_selection_and_generation() {
        let scratch = crate::test_support::Scratch::new();
        let path = scratch.join("servers.json");
        let mut selection = crate::selection::ServerSelection::load(path.clone()).unwrap();
        selection
            .select_named(&Deployment::parse("https://saved.test/").unwrap(), None)
            .unwrap();
        let saved = std::fs::read(&path).unwrap();
        let host = Mutex::new(Switcher::new(Ok(selection)));
        let generation = locked(&host).unwrap().generation;
        let dev_url = url::Url::parse("http://127.0.0.1:5173/").unwrap();
        let reserved = Deployment::parse("https://ipc.localhost:8080/").unwrap();
        assert_eq!(
            begin_desktop(&host, generation, reserved, None, Some(&dev_url)).unwrap_err(),
            "The selected URL is reserved for the Garcon launcher."
        );
        assert_eq!(locked(&host).unwrap().generation, generation);
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        if tauri::is_dev() {
            let nested = Deployment::parse("http://127.0.0.1:5173/nested/").unwrap();
            assert!(begin_desktop(&host, generation, nested, None, Some(&dev_url)).is_err());
            assert_eq!(locked(&host).unwrap().generation, generation);
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }
        let adjacent = Deployment::parse("http://127.0.0.1:5174/").unwrap();
        assert!(begin_desktop(&host, generation, adjacent, None, Some(&dev_url)).is_ok());
    }
}
