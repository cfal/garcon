#[cfg(target_os = "android")]
mod android_webview;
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

#[cfg(target_os = "ios")]
use objc2::rc::Retained;
#[cfg(target_os = "ios")]
use objc2_ui_kit::UIWindowScene;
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
                Err("Server connections are unavailable in this unsupported build.".to_string())
            } else {
                app.path()
                    .app_data_dir()
                    .map_err(|_| "Unable to locate the app settings directory.".to_string())
                    .and_then(|directory| ServerSelection::load(directory.join("servers.json")))
            };
            app.manage(Mutex::new(switcher::Switcher::new(selection)));
            #[cfg(target_os = "android")]
            android_webview::install(app.handle());
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            host::install_menu(app.handle())?;
            #[cfg(target_os = "ios")]
            if let Some(scene) = ios_webview::first_unowned_application_scene() {
                create_ios_window(app.handle(), scene, None)?;
            }
            #[cfg(not(target_os = "ios"))]
            create_main_window(app.handle(), mode, "main")?;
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
                tauri::RunEvent::SceneRequested { scene, options, .. }
                    if ios_webview::is_application_scene(&scene) =>
                {
                    if let Ok(target) = scene.downcast::<UIWindowScene>() {
                        let opened_from = ios_webview::chooser_origin(&options);
                        let _ = create_ios_window(app, target, opened_from);
                    }
                }
                _ => {}
            }
        });
}

#[cfg(target_os = "ios")]
fn create_ios_window(
    app: &tauri::AppHandle,
    intended_scene: Retained<UIWindowScene>,
    opened_from: Option<String>,
) -> tauri::Result<tauri::WebviewWindow> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(2);
    let label = if app.get_webview_window("main").is_none() {
        "main".to_string()
    } else {
        format!(
            "ios-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    };
    let host = app.state::<host::Host>();
    if let Ok(mut host) = host.lock() {
        host.register_ios_window(&label, None);
        if let Some(window) = host.ios_windows.get_mut(&label) {
            window.opened_from = opened_from;
        }
    }
    let result = create_main_window(
        app,
        platform::ConnectionMode::SingleWebview,
        &label,
        intended_scene,
    );
    if result.is_err()
        && let Ok(mut host) = host.lock()
    {
        host.unregister_ios_window(&label);
    }
    result
}

fn create_main_window(
    app: &tauri::AppHandle,
    mode: platform::ConnectionMode,
    label: &str,
    #[cfg(target_os = "ios")] intended_scene: Retained<UIWindowScene>,
) -> tauri::Result<tauri::WebviewWindow> {
    #[cfg(target_os = "ios")]
    let _ = mode;
    #[cfg(not(target_os = "android"))]
    let dev_url = app.config().build.dev_url.clone();
    let navigation_app = app.clone();
    #[cfg(target_os = "ios")]
    let page_load_app = app.clone();
    let chooser =
        WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into())).title("Garcon");
    #[cfg(target_os = "ios")]
    let navigation_label = label.to_string();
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
    let chooser = chooser.initialization_script(ios_webview::bridge_script(
        dev_url.as_ref(),
        ios_webview::supports_multiple_scenes(),
    ));
    #[cfg(target_os = "android")]
    let chooser = chooser.initialization_script(android_webview::bridge_script());
    let chooser = chooser
        .on_navigation(move |url| {
            #[cfg(target_os = "ios")]
            {
                ios_webview::handle_navigation(&navigation_app, &navigation_label, url)
            }
            #[cfg(target_os = "android")]
            {
                android_webview::allowed(&navigation_app, url)
            }
            #[cfg(desktop)]
            {
                let host = navigation_app.state::<host::Host>();
                let Ok(host) = host.lock() else {
                    return false;
                };
                let active = host.active_deployment();
                platform::main_navigation_allowed(mode, active, url, dev_url.as_ref())
            }
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
    #[cfg(target_os = "ios")]
    let chooser = chooser.on_page_load(move |window, payload| {
        ios_webview::handle_page_load(&page_load_app, &window, &payload);
    });
    let chooser = chooser.build()?;
    #[cfg(target_os = "ios")]
    {
        ios_webview::install(&chooser, intended_scene)?;
        ios_webview::notify_choosers(app);
    }
    let handle = app.clone();
    #[cfg(target_os = "ios")]
    let label = label.to_string();
    chooser.on_window_event(move |event| {
        #[cfg(target_os = "ios")]
        if matches!(event, tauri::WindowEvent::Destroyed) {
            ios_webview::handle_window_destroyed(&handle, &label);
        } else if matches!(event, tauri::WindowEvent::Suspended) {
            ios_webview::snapshot(&handle, &label);
        }
        #[cfg(desktop)]
        if let tauri::WindowEvent::Focused(focused) = event {
            loading::chooser_focus_changed(&handle, *focused);
        }
        #[cfg(not(target_os = "ios"))]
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
