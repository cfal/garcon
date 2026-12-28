mod chrome;
mod connection;
mod deployment;
mod external_links;
mod host;
#[cfg(target_os = "ios")]
mod ios_webview;
#[cfg(desktop)]
mod loading;
mod platform;
mod selection;
mod switcher;

use selection::ServerSelection;
use std::sync::Mutex;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            host::server_choices,
            host::connect_server,
            host::cancel_chooser,
            host::remove_recent,
            host::retry_connection,
            host::cancel_connection,
            host::show_connection
        ])
        .setup(|app| {
            #[cfg(target_os = "linux")]
            chrome::setup()?;
            let mode = platform::connection_mode(std::env::consts::OS);
            let selection = if mode == platform::ConnectionMode::Disabled {
                Err(
                    "Server connections are unavailable in the Android build-only preview."
                        .to_string(),
                )
            } else {
                app.path()
                    .app_data_dir()
                    .map_err(|_| "Unable to locate the app settings directory.".to_string())
                    .and_then(|directory| ServerSelection::load(directory.join("servers.json")))
            };
            app.manage(Mutex::new(switcher::Switcher::new(selection)));
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            host::install_menu(app.handle())?;
            create_main_window(app.handle(), mode)?;
            Ok(())
        });
    #[cfg(target_os = "ios")]
    let builder =
        builder.on_web_content_process_terminate(ios_webview::handle_content_process_terminate);
    builder
        .build(tauri::generate_context!())
        .expect("failed to build Garcon native client")
        .run(|app, event| {
            #[cfg(not(target_os = "ios"))]
            let _ = (app, event);
            #[cfg(target_os = "ios")]
            match event {
                tauri::RunEvent::ExitRequested {
                    code: None, api, ..
                } => api.prevent_exit(),
                tauri::RunEvent::SceneRequested { .. }
                    if app.get_webview_window("main").is_none() =>
                {
                    let _ =
                        create_main_window(app, platform::connection_mode(std::env::consts::OS));
                }
                _ => {}
            }
        });
}

fn create_main_window(
    app: &tauri::AppHandle,
    mode: platform::ConnectionMode,
) -> tauri::Result<tauri::WebviewWindow> {
    let dev_url = app.config().build.dev_url.clone();
    let navigation_app = app.clone();
    #[cfg(target_os = "ios")]
    let page_load_app = app.clone();
    #[cfg(target_os = "ios")]
    let page_load_dev_url = dev_url.clone();
    let chooser = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Garcon");
    #[cfg(desktop)]
    let chooser = chooser.inner_size(520.0, 720.0);
    let chooser = chooser.visible(cfg!(mobile)).disable_drag_drop_handler();
    #[cfg(target_os = "ios")]
    let chooser = if ios_webview::is_ipad() {
        chooser.with_input_accessory_view_builder(|_| None)
    } else {
        chooser
    };
    #[cfg(target_os = "ios")]
    let chooser = chooser.initialization_script(ios_webview::bridge_script(dev_url.as_ref()));
    let chooser = chooser
        .on_navigation(move |url| {
            #[cfg(target_os = "ios")]
            if mode == platform::ConnectionMode::SingleWebview {
                return ios_webview::handle_navigation(&navigation_app, url, dev_url.as_ref());
            }
            let host = navigation_app.state::<host::Host>();
            let Ok(host) = host.lock() else {
                return false;
            };
            let active = host.active_deployment();
            platform::main_navigation_allowed(mode, active, url, dev_url.as_ref())
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
    #[cfg(target_os = "ios")]
    let chooser = chooser.on_page_load(move |window, payload| {
        ios_webview::handle_page_load(
            &page_load_app,
            &window,
            &payload,
            page_load_dev_url.as_ref(),
        );
    });
    let chooser = chooser.build()?;
    #[cfg(target_os = "ios")]
    ios_webview::install(&chooser)?;
    let handle = app.clone();
    chooser.on_window_event(move |event| {
        #[cfg(target_os = "ios")]
        if matches!(event, tauri::WindowEvent::Destroyed) {
            ios_webview::handle_window_destroyed(&handle);
        }
        #[cfg(desktop)]
        if let tauri::WindowEvent::Focused(focused) = event {
            loading::chooser_focus_changed(&handle, *focused);
        }
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            let host = handle.state::<host::Host>();
            let Ok(host) = host.lock() else {
                return;
            };
            #[cfg(desktop)]
            if let Some(attempt) = &host.attempt {
                api.prevent_close();
                let id = attempt.id;
                drop(host);
                let _ = loading::cancel(&handle, id);
                return;
            }
            if mode == platform::ConnectionMode::Switcher && !host.windows.is_empty() {
                api.prevent_close();
                let generation = host.generation;
                drop(host);
                if let Some(window) = handle.get_webview_window("main") {
                    let _ = host::cancel_chooser(generation, window, handle.state());
                }
            } else {
                handle.exit(0);
            }
        }
    });
    #[cfg(desktop)]
    chrome::show_initial(&chooser)?;
    Ok(chooser)
}
