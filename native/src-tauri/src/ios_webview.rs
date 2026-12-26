use crate::{
    host::Host,
    platform::{SingleWebviewNavigation, external_web_url},
    switcher::Switcher,
};
use objc2::{
    MainThreadMarker,
    ffi::class_addMethod,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, Sel},
};
use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};
use objc2_ui_kit::{
    UIApplication, UIApplicationOpenExternalURLOptionsKey, UIKeyCommand, UIKeyModifierFlags,
    UIView, UIViewController,
};
use std::{ffi::CStr, sync::OnceLock};
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

const STEER_SELECTOR: &CStr = c"garconNativeSteerOrSubmit:";
const STEER_ENCODING: &CStr = c"v@:@";
const STEER_EVENT: &str = "window.dispatchEvent(new CustomEvent('garcon-native-key', { detail: { action: 'steer-or-submit' } }));";
static STEER_APP: OnceLock<AppHandle> = OnceLock::new();
static STEER_METHOD: OnceLock<()> = OnceLock::new();

struct ActiveCapture {
    id: u64,
    generation: u64,
}

pub(crate) fn bridge_script(dev_url: Option<&Url>) -> String {
    let dev_origin = if tauri::is_dev() {
        dev_url.map(|url| url.origin().ascii_serialization())
    } else {
        None
    };
    let dev_origin = serde_json::to_string(&dev_origin).unwrap_or_else(|_| "null".into());
    format!(
        "{}(false, true, {dev_origin});",
        include_str!("../bridge.js")
    )
}

pub(crate) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    window.with_webview(move |platform| {
        // SAFETY: Tauri returns a live WKWebView, which is a UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
            return;
        };
        let assistant = webview.inputAssistantItem();
        let groups = NSArray::new();
        assistant.setLeadingBarButtonGroups(&groups);
        assistant.setTrailingBarButtonGroups(&groups);
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: Tauri returns its live hosting UIViewController.
        let Some(controller) = (unsafe {
            Retained::<UIViewController>::retain(
                platform.view_controller().cast::<UIViewController>(),
            )
        }) else {
            return;
        };
        install_key_command(&controller, &app, mtm);
    })
}

fn install_key_command(controller: &UIViewController, app: &AppHandle, mtm: MainThreadMarker) {
    let selector = Sel::register(STEER_SELECTOR);
    if STEER_METHOD.get().is_none() {
        // SAFETY: The class is live, the selector is new, and the IMP signature matches v@:@.
        let added = unsafe {
            let implementation: Imp = std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyObject, Sel, &UIKeyCommand),
                Imp,
            >(handle_steer_or_submit);
            class_addMethod(
                controller.class() as *const AnyClass as *mut AnyClass,
                selector,
                implementation,
                STEER_ENCODING.as_ptr(),
            )
        };
        if !added.is_true() || STEER_METHOD.set(()).is_err() {
            return;
        }
    }
    let _ = STEER_APP.set(app.clone());
    // SAFETY: The selector was registered above with a matching object-argument method.
    let command = unsafe {
        UIKeyCommand::keyCommandWithInput_modifierFlags_action(
            &NSString::from_str("\r"),
            UIKeyModifierFlags::Control,
            selector,
            mtm,
        )
    };
    command.setWantsPriorityOverSystemBehavior(true);
    controller.addKeyCommand(&command);
}

unsafe extern "C-unwind" fn handle_steer_or_submit(
    _receiver: &AnyObject,
    _selector: Sel,
    _sender: &UIKeyCommand,
) {
    dispatch_steer_or_submit();
}

fn dispatch_steer_or_submit() {
    let Some(app) = STEER_APP.get() else {
        return;
    };
    let host = app.state::<Host>();
    let Ok(host) = host.lock() else {
        return;
    };
    if host.attempt.is_some() || host.chooser_open {
        return;
    }
    let Some(deployment) = host.active_deployment().cloned() else {
        return;
    };
    drop(host);
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if !window.url().is_ok_and(|url| deployment.allows(&url)) {
        return;
    }
    let _ = window.eval(STEER_EVENT);
}

pub(crate) fn handle_navigation(app: &AppHandle, url: &Url, dev_url: Option<&Url>) -> bool {
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return false;
    };
    match crate::platform::single_webview_navigation(host.active_deployment(), url, dev_url) {
        SingleWebviewNavigation::Allow => true,
        SingleWebviewNavigation::Deny | SingleWebviewNavigation::Ready => false,
        SingleWebviewNavigation::ReturnToChooser => {
            let Some(generation) = host.clear_active_deployment() else {
                return false;
            };
            let Some(launcher) = launcher_url(dev_url) else {
                return false;
            };
            drop(host);
            navigate_to_launcher(app, generation, launcher);
            false
        }
        SingleWebviewNavigation::Reload => {
            let Some(capture) = active_capture(&host) else {
                return false;
            };
            let Some(target) = host
                .windows
                .get(&capture.id)
                .map(|window| window.deployment.url().clone())
            else {
                return false;
            };
            drop(host);
            navigate_to_active(app, capture, target);
            false
        }
        SingleWebviewNavigation::OpenExternal => {
            let Some(capture) = active_capture(&host) else {
                return false;
            };
            drop(host);
            open_external_when_current(app, capture, url.clone(), dev_url.cloned());
            false
        }
    }
}

pub(crate) fn handle_new_window(app: &AppHandle, url: &Url, dev_url: Option<&Url>) {
    let host = app.state::<Host>();
    let Ok(host) = host.lock() else {
        return;
    };
    if crate::platform::single_webview_navigation(host.active_deployment(), url, dev_url)
        != SingleWebviewNavigation::OpenExternal
    {
        return;
    }
    let Some(capture) = active_capture(&host) else {
        return;
    };
    drop(host);
    open_external_when_current(app, capture, url.clone(), dev_url.cloned());
}

fn active_capture(host: &Switcher) -> Option<ActiveCapture> {
    host.windows.keys().next_back().map(|id| ActiveCapture {
        id: *id,
        generation: host.generation,
    })
}

fn launcher_url(dev_url: Option<&Url>) -> Option<Url> {
    if tauri::is_dev()
        && let Some(dev_url) = dev_url
    {
        return Some(dev_url.clone());
    }
    Url::parse("tauri://localhost/").ok()
}

fn navigate_to_launcher(app: &AppHandle, generation: u64, launcher: Url) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let current = handle
            .state::<Host>()
            .lock()
            .is_ok_and(|host| host.generation == generation && host.windows.is_empty());
        if !current {
            return;
        }
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.navigate(launcher);
        }
    });
}

fn navigate_to_active(app: &AppHandle, capture: ActiveCapture, target: Url) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if !active_target_is_current(&handle, &capture, &target) {
            return;
        }
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.navigate(target);
        }
    });
}

fn active_target_is_current(app: &AppHandle, capture: &ActiveCapture, target: &Url) -> bool {
    app.state::<Host>().lock().is_ok_and(|host| {
        host.generation == capture.generation
            && host
                .windows
                .get(&capture.id)
                .is_some_and(|window| window.deployment.url() == target)
    })
}

fn open_external_when_current(
    app: &AppHandle,
    capture: ActiveCapture,
    target: Url,
    dev_url: Option<Url>,
) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let current = handle.state::<Host>().lock().is_ok_and(|host| {
            host.generation == capture.generation
                && host.windows.contains_key(&capture.id)
                && crate::platform::single_webview_navigation(
                    host.active_deployment(),
                    &target,
                    dev_url.as_ref(),
                ) == SingleWebviewNavigation::OpenExternal
        });
        if current {
            let _ = open_external_url(&target);
        }
    });
}

pub(crate) fn open_external_url(url: &Url) -> Result<(), String> {
    if !external_web_url(url) {
        return Err("Only external HTTP and HTTPS URLs can be opened.".into());
    }
    let mtm = MainThreadMarker::new().ok_or("URL opening requires the main thread.")?;
    let url = NSURL::URLWithString(&NSString::from_str(url.as_str()))
        .ok_or("The external URL could not be opened.")?;
    let options = NSDictionary::<UIApplicationOpenExternalURLOptionsKey, AnyObject>::dictionary();
    // SAFETY: The options dictionary uses the declared key and object types.
    unsafe {
        UIApplication::sharedApplication(mtm)
            .openURL_options_completionHandler(&url, &options, None)
    };
    Ok(())
}
