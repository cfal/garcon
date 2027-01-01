#[cfg(mobile)]
compile_error!("The Tauri host is desktop only");
mod chrome;
mod connection;
mod deployment;
#[cfg(any(target_os = "linux", test))]
mod external_links;
mod host;
mod loading;
mod platform;
#[cfg(test)]
mod policy_vectors;
mod selection;
mod switcher;
#[cfg(test)]
mod test_support;

use selection::ServerSelection;
use std::sync::Mutex;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

pub fn run() {
    tauri::Builder::default()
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
            let selection = app
                .path()
                .app_data_dir()
                .map_err(|_| "Unable to locate the app settings directory.".to_string())
                .and_then(|directory| ServerSelection::load(directory.join("servers.json")));
            app.manage(Mutex::new(switcher::Switcher::new(selection)));
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            host::install_menu(app.handle())?;
            create_main_window(app.handle())?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Garcon native client")
        .run(|_, _| {});
}

fn create_main_window(app: &tauri::AppHandle) -> tauri::Result<()> {
    let dev_url = app.config().build.dev_url.clone();
    let chooser = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Garcon")
        .inner_size(520.0, 720.0)
        .visible(false)
        .disable_drag_drop_handler()
        .on_navigation(move |url| platform::launcher_url_allowed(url, dev_url.as_ref()))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build()?;
    let handle = app.clone();
    chooser.on_window_event(move |event| {
        if let tauri::WindowEvent::Focused(focused) = event {
            loading::chooser_focus_changed(&handle, *focused);
        }
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            let host = handle.state::<host::Host>();
            let Ok(host) = host.lock() else {
                return;
            };
            if let Some(attempt) = &host.attempt {
                api.prevent_close();
                let id = attempt.id;
                drop(host);
                let _ = loading::cancel(&handle, id);
                return;
            }
            if !host.windows.is_empty() {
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
    chrome::show_initial(&chooser)
}
