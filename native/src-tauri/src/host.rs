#[cfg(desktop)]
use crate::platform::{CHOOSER_REQUEST, CLOSE_WINDOW_REQUEST, READY_REQUEST, RELOAD_REQUEST};
#[cfg(desktop)]
use crate::switcher::window_label;
use crate::{
    deployment::Deployment,
    platform::{ConnectionMode, connection_mode},
    switcher::{ServerChoices, Switcher},
};
use std::sync::{Mutex, MutexGuard};
use tauri::{Manager, WebviewWindow};

pub(crate) type Host = Mutex<Switcher>;

#[cfg(any(desktop, test))]
fn can_close_remote(host: &Switcher, id: u64) -> bool {
    host.windows.contains_key(&id) && host.attempt.as_ref().is_none_or(|attempt| attempt.id != id)
}

pub(crate) fn locked(host: &Host) -> Result<MutexGuard<'_, Switcher>, String> {
    host.lock()
        .map_err(|_| "Server settings are unavailable.".into())
}

#[cfg(any(desktop, test))]
fn dispatch_chooser_request(host: &Host, id: u64, dispatch: impl FnOnce(u64, bool)) {
    let presentation = host.lock().ok().and_then(|mut host| {
        if !host.windows.contains_key(&id) {
            return None;
        }
        let opened = host.request_chooser(Some(id));
        host.chooser_open.then_some((host.generation, opened))
    });
    if let Some((revision, opened)) = presentation {
        dispatch(revision, opened);
    }
}

#[cfg(any(target_os = "ios", test))]
fn registered_launcher(host: &Switcher, label: &str) -> bool {
    (label == "main" || label.starts_with("ios-")) && host.ios_windows.contains_key(label)
}

fn launcher(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    let allowed = {
        let host = locked(window.state::<Host>().inner())?;
        registered_launcher(&host, window.label())
    };
    #[cfg(not(target_os = "ios"))]
    let allowed = window.label() == "main";
    if !allowed {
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
    #[cfg(target_os = "ios")]
    return locked(host.inner())?.ios_choices(
        window.label(),
        crate::ios_webview::supports_multiple_scenes(),
    );
    #[cfg(not(target_os = "ios"))]
    locked(host.inner())?.choices(connection_mode(std::env::consts::OS))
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
    host.for_window(window.label())?
        .check_generation(generation)?;
    host.selection
        .as_mut()
        .map_err(|error| error.clone())?
        .remove_recent(&url)?;
    drop(host);
    #[cfg(target_os = "ios")]
    crate::ios_webview::notify_choosers(window.app_handle());
    Ok(())
}

#[tauri::command]
pub(crate) fn cancel_chooser(
    generation: u64,
    window: WebviewWindow,
    host: tauri::State<'_, Host>,
) -> Result<(), String> {
    launcher(&window)?;
    let mode = connection_mode(std::env::consts::OS);
    if mode == ConnectionMode::SingleWebview {
        #[cfg(target_os = "ios")]
        {
            let choices = locked(host.inner())?.ios_choices(
                window.label(),
                crate::ios_webview::supports_multiple_scenes(),
            )?;
            if choices.generation == generation && choices.can_cancel {
                return crate::ios_webview::request_close_chooser_window(
                    window.app_handle(),
                    window.label(),
                );
            }
        }
        return Err("The single server window cannot be cancelled.".into());
    }
    let target = locked(host.inner())?.cancel_chooser(generation, mode)?;
    window.hide().map_err(|_| "Unable to close the chooser.")?;
    if let Some(remote) = window
        .app_handle()
        .get_webview_window(&crate::switcher::window_label(target))
    {
        #[cfg(desktop)]
        let _ = remote.unminimize();
        let _ = remote.set_focus();
    }
    Ok(())
}

#[cfg(any(test, not(target_os = "ios")))]
fn begin_single_webview(
    host: &mut Switcher,
    generation: u64,
    deployment: Deployment,
    name: Option<String>,
    dev_url: Option<&url::Url>,
) -> Result<u64, String> {
    if crate::platform::is_reserved_launcher_origin(deployment.url(), dev_url) {
        return Err("The selected URL is reserved for the Garcon launcher.".into());
    }
    host.begin(generation, deployment, name)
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
    let mode = connection_mode(std::env::consts::OS);
    if mode == ConnectionMode::Disabled {
        return Err("Server connections are unavailable in the Android build-only preview.".into());
    }
    let deployment = Deployment::parse(&url)?;
    let (id, attempt_generation) = if mode == ConnectionMode::SingleWebview {
        let mut host = locked(app.state::<Host>().inner())?;
        #[cfg(target_os = "ios")]
        {
            if crate::platform::is_reserved_launcher_origin(
                deployment.url(),
                app.config().build.dev_url.as_ref(),
            ) {
                return Err("The selected URL is reserved for the Garcon launcher.".into());
            }
            host.begin_ios(window.label(), generation, deployment.clone(), name)?
        }
        #[cfg(not(target_os = "ios"))]
        {
            let id = begin_single_webview(
                &mut host,
                generation,
                deployment.clone(),
                name,
                app.config().build.dev_url.as_ref(),
            )?;
            (id, host.generation)
        }
    } else {
        (
            locked(app.state::<Host>().inner())?.begin(generation, deployment.clone(), name)?,
            0,
        )
    };
    if mode == ConnectionMode::SingleWebview {
        let result = window
            .navigate(deployment.url().clone())
            .map_err(|_| "Unable to open the server.".to_string());
        if result.is_ok() {
            #[cfg(target_os = "ios")]
            {
                crate::ios_webview::arm_connection_timeout(
                    &app,
                    window.label(),
                    id,
                    attempt_generation,
                );
            }
            let _ = window.eval(format!(
                "window.dispatchEvent(new Event('{}'));",
                crate::switcher::CHOOSER_UPDATE_EVENT
            ));
        } else {
            let _ = locked(app.state::<Host>().inner())?
                .for_window(window.label())?
                .cancel_attempt_if_current(id, attempt_generation);
            let _ = window.eval(format!(
                "window.dispatchEvent(new Event('{}'));",
                crate::switcher::CHOOSER_UPDATE_EVENT
            ));
        }
        return result;
    }
    #[cfg(desktop)]
    {
        crate::loading::refresh(&app);
        crate::loading::start(&app, id);
        Ok(())
    }
    #[cfg(mobile)]
    {
        let _ = id;
        Err("The desktop server chooser is unavailable on this platform.".into())
    }
}

#[tauri::command]
pub(crate) fn retry_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    let mode = connection_mode(std::env::consts::OS);
    if mode == ConnectionMode::SingleWebview {
        let (id, target, generation) = {
            let mut host = locked(app.state::<Host>().inner())?;
            let host = host.for_window(window.label())?;
            let id = host.retry_attempt(id)?;
            let target = host.attempt(id)?.target.url.clone();
            (id, target, host.generation)
        };
        let result = window
            .navigate(target)
            .map_err(|_| "Unable to retry the server.".to_string());
        if result.is_ok() {
            #[cfg(target_os = "ios")]
            crate::ios_webview::arm_connection_timeout(&app, window.label(), id, generation);
            #[cfg(not(target_os = "ios"))]
            let _ = generation;
        } else {
            locked(app.state::<Host>().inner())?
                .for_window(window.label())?
                .cancel_attempt(id)?;
        }
        let _ = window.eval(format!(
            "window.dispatchEvent(new Event('{}'));",
            crate::switcher::CHOOSER_UPDATE_EVENT
        ));
        return result;
    }
    #[cfg(desktop)]
    return crate::loading::retry(&app, id);
    #[cfg(mobile)]
    {
        let _ = (id, app);
        Err("Desktop connections are unavailable.".into())
    }
}

#[tauri::command]
pub(crate) fn cancel_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    let mode = connection_mode(std::env::consts::OS);
    if mode == ConnectionMode::SingleWebview {
        let cancelled = locked(app.state::<Host>().inner())?
            .for_window(window.label())?
            .cancel_single_webview_attempt(id)?;
        if cancelled {
            #[cfg(target_os = "ios")]
            {
                crate::ios_webview::unhide(&window);
                crate::ios_webview::stop_loading(&window);
            }
            let _ = window.eval(format!(
                "window.dispatchEvent(new Event('{}'));",
                crate::switcher::CHOOSER_UPDATE_EVENT
            ));
        }
        return Ok(());
    }
    #[cfg(desktop)]
    return crate::loading::cancel(&app, id);
    #[cfg(mobile)]
    {
        let _ = (id, app);
        Err("Desktop connections are unavailable.".into())
    }
}

#[tauri::command]
pub(crate) fn show_connection(
    id: u64,
    window: WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    launcher(&window)?;
    #[cfg(desktop)]
    return crate::loading::show(&app, id);
    #[cfg(mobile)]
    {
        let _ = (id, app);
        Err("Desktop connections are unavailable.".into())
    }
}

#[cfg(desktop)]
fn request_reload(app: &tauri::AppHandle, source: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let capture = (|| -> Result<Option<u64>, String> {
            let server = {
                let binding = handle.state::<Host>();
                let host = locked(binding.inner())?;
                let server = host
                    .windows
                    .get(&source)
                    .ok_or("The server window was closed.")?;
                if host.chooser_open || host.attempt.is_some() {
                    return Ok(None);
                }
                server.clone()
            };
            let window = handle
                .get_webview_window(&window_label(source))
                .ok_or("The server window was closed.")?;
            let target = crate::connection::ConnectionTarget {
                server,
                url: window.url().map_err(|_| "Unable to read the server URL.")?,
                placement: Some(crate::connection::WindowPlacement {
                    size: window
                        .inner_size()
                        .map_err(|_| "Unable to read window size.")?,
                    position: window.outer_position().ok(),
                    maximized: window.is_maximized().unwrap_or(false),
                }),
            };
            locked(handle.state::<Host>().inner())?
                .begin_reload(source, target)
                .map(Some)
        })();
        match capture {
            Ok(Some(id)) => {
                if present_chooser(&handle).is_err() {
                    let _ = crate::loading::cancel(&handle, id);
                    return;
                }
                crate::loading::start(&handle, id);
            }
            Ok(None) | Err(_) => request_host_chooser(&handle, Some(source)),
        }
    });
}

#[cfg(desktop)]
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
        "{}({}, false, null, true);",
        include_str!("../bridge.js"),
        server.titlebar_hidden
    ))
    .on_navigation(move |destination| {
        if destination.as_str() == CLOSE_WINDOW_REQUEST {
            if navigation_app
                .state::<Host>()
                .lock()
                .is_ok_and(|host| can_close_remote(&host, id))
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
            dispatch_chooser_request(&host, id, |revision, opened| {
                let handle = navigation_app.clone();
                let _ = navigation_app.run_on_main_thread(move || {
                    let current = handle.state::<Host>().lock().is_ok_and(|host| {
                        host.generation == revision
                            && host.windows.contains_key(&id)
                            && host.chooser_open
                    });
                    if current {
                        if opened {
                            let _ = present_chooser(&handle);
                        } else {
                            let _ = focus_chooser(&handle);
                        }
                    }
                });
            });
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
                let _ = present_chooser(&handle);
            } else {
                if show {
                    let _ = focus_chooser(&handle);
                }
                if show || loading {
                    crate::loading::refresh(&handle);
                }
            }
        }
        _ => {}
    });
    crate::external_links::install(&window, id)
        .map_err(|_| "Unable to install native link handling. Choose another server or retry.")?;
    let handle = app.clone();
    crate::chrome::prepare(&window, move |result| {
        crate::loading::prepared(&handle, id, result)
    })
    .map_err(|_| "Unable to prepare the server window. Retry or choose another server.")?;
    Ok(())
}

#[cfg(desktop)]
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

#[cfg(desktop)]
pub(crate) fn present_chooser(app: &tauri::AppHandle) -> tauri::Result<()> {
    focus_chooser(app)?;
    if let Some(window) = app.get_webview_window("main") {
        window.eval("window.dispatchEvent(new Event('garcon-chooser-open'))")?;
    }
    Ok(())
}

#[cfg(desktop)]
fn focus_chooser(app: &tauri::AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        window.unminimize()?;
        crate::chrome::present(&window)?;
    }
    Ok(())
}

#[cfg(desktop)]
pub(crate) fn request_host_chooser(app: &tauri::AppHandle, source: Option<u64>) {
    let refresh = {
        let Ok(mut host) = app.state::<Host>().inner().lock() else {
            return;
        };
        if source.is_some_and(|id| !host.windows.contains_key(&id)) {
            return;
        }
        if host.chooser_open {
            false
        } else {
            if !host.request_chooser(source) {
                return;
            }
            true
        }
    };
    if refresh {
        let _ = present_chooser(app);
    } else {
        let _ = focus_chooser(app);
    }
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
    fn ios_launcher_commands_require_a_live_registered_label() {
        let mut host = Switcher::new(Err("No settings".into()));
        for label in ["main", "ios-2", "server-2"] {
            assert!(!registered_launcher(&host, label));
            host.register_ios_window(label, None);
            assert_eq!(registered_launcher(&host, label), label != "server-2");
            host.unregister_ios_window(label);
            assert!(!registered_launcher(&host, label));
        }
    }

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
        dispatch_chooser_request(&host, 3, |revision, opened| {
            let current = host.try_lock().expect("presentation must not deadlock");
            assert_eq!(current.generation, revision);
            assert!(current.chooser_open);
            assert!(opened);
            presented += 1;
        });
        dispatch_chooser_request(&host, 3, |revision, opened| {
            let current = host.try_lock().expect("presentation must not deadlock");
            assert_eq!(current.generation, revision);
            assert_eq!(current.chooser_source, Some(3));
            assert!(!opened);
            presented += 1;
        });
        dispatch_chooser_request(&host, 2, |_, _| panic!("unknown page"));
        assert_eq!(presented, 2);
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
        assert!(can_close_remote(&switcher, 7));
        assert!(!can_close_remote(&switcher, 8));
        assert!(!can_close_remote(&switcher, 99));
        let host = Mutex::new(switcher);
        for _ in 0..2 {
            let mut presented = false;
            dispatch_chooser_request(&host, 7, |revision, opened| {
                let current = host.try_lock().expect("presentation must not deadlock");
                assert_eq!(revision, 9);
                assert_eq!(current.chooser_source, Some(3));
                assert_eq!(current.attempt(8).unwrap().source, Some(3));
                assert!(!opened);
                presented = true;
            });
            assert!(presented);
        }
        dispatch_chooser_request(&host, 99, |_, _| panic!("unknown page"));
    }

    #[test]
    fn ios_reserved_launcher_deployments_do_not_persist_or_advance_generation() {
        let directory = std::env::temp_dir().join(format!(
            "garcon-native-reserved-launcher-{}",
            std::process::id()
        ));
        let selection = crate::selection::ServerSelection::load(directory.join("servers.json"));
        let mut host = Switcher::new(selection);
        let first = host
            .begin(
                0,
                Deployment::parse("https://saved.test/mount/").unwrap(),
                None,
            )
            .unwrap();
        host.complete_attempt(first).unwrap();
        let generation = host.generation;
        let saved = std::fs::read(directory.join("servers.json")).unwrap();
        let recents = host.choices(ConnectionMode::Switcher).unwrap().recents;
        let reserved = Deployment::parse("https://tauri.localhost/help").unwrap();
        assert!(begin_single_webview(&mut host, generation, reserved, None, None).is_err());
        let dev_url = url::Url::parse("http://127.0.0.1:5173/").unwrap();
        if tauri::is_dev() {
            let dev_reserved = Deployment::parse("http://127.0.0.1:5173/help").unwrap();
            assert!(
                begin_single_webview(&mut host, generation, dev_reserved, None, Some(&dev_url),)
                    .is_err()
            );
        }
        assert_eq!(host.generation, generation);
        assert!(host.attempt.is_none());
        assert_eq!(host.windows.len(), 1);
        assert_eq!(
            host.choices(ConnectionMode::Switcher)
                .unwrap()
                .recents
                .len(),
            recents.len()
        );
        assert_eq!(
            std::fs::read(directory.join("servers.json")).unwrap(),
            saved
        );
        let positive = Deployment::parse("http://127.0.0.1:5174/").unwrap();
        assert!(
            begin_single_webview(&mut host, generation, positive, None, Some(&dev_url)).is_ok()
        );
        drop(host);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
