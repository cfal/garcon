use crate::{
    deployment::Deployment, external_links::destination, host::Host,
    platform::SingleWebviewNavigation, switcher::Switcher,
};
use block2::RcBlock;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, define_class,
    ffi::class_addMethod,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel},
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol,
    NSOperationQueue, NSString, NSURL,
};
use objc2_ui_kit::{
    UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle, UIApplication,
    UIApplicationOpenExternalURLOptionsKey, UIDevice, UIKeyCommand, UIKeyModifierFlags,
    UIKeyboardDidShowNotification, UIKeyboardWillChangeFrameNotification,
    UIKeyboardWillShowNotification, UIUserInterfaceIdiom, UIView, UIViewController,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebViewConfiguration,
};
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    ptr::NonNull,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

const STEER_SELECTOR: &CStr = c"garconNativeSteerOrSubmit:";
const STEER_ENCODING: &CStr = c"v@:@";
pub(crate) const KEYBOARD_MESSAGE_HANDLER: &str = "garconKeyboard";
const STEER_EVENT: &str = "window.dispatchEvent(new CustomEvent('garcon-native-key', { detail: { action: 'steer-or-submit' } }));";
static STEER_APP: OnceLock<AppHandle> = OnceLock::new();
static STEER_METHOD: OnceLock<()> = OnceLock::new();

thread_local! {
    static STEER_COMMAND: RefCell<Option<Retained<UIKeyCommand>>> = const { RefCell::new(None) };
    static STEER_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static KEYBOARD_HANDLER: RefCell<Option<Retained<GarconKeyboardHandler>>> = const { RefCell::new(None) };
    static KEYBOARD_OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
struct ActiveCapture {
    id: u64,
    generation: u64,
    document_generation: u64,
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

pub(crate) fn is_ipad() -> bool {
    MainThreadMarker::new().is_some_and(idiom_is_ipad)
}

fn idiom_is_ipad(mtm: MainThreadMarker) -> bool {
    UIDevice::currentDevice(mtm).userInterfaceIdiom() == UIUserInterfaceIdiom::Pad
}

pub(crate) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    window.with_webview(move |platform| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns a live WKWebView UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
            return;
        };
        clear_input_assistant(&webview, mtm);
        install_keyboard_message_handler(&webview, &app, mtm);
        install_keyboard_observers(&app, mtm);
        // SAFETY: On the main thread, Tauri returns its live hosting UIViewController.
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

fn clear_input_assistant(webview: &UIView, mtm: MainThreadMarker) {
    if !idiom_is_ipad(mtm) {
        return;
    }
    let item = webview.inputAssistantItem();
    item.setLeadingBarButtonGroups(&NSArray::new());
    item.setTrailingBarButtonGroups(&NSArray::new());
}

fn clear_main_input_assistant(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.with_webview(move |platform| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns a live WKWebView UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
            return;
        };
        clear_input_assistant(&webview, mtm);
    });
}

pub(crate) struct GarconKeyboardHandlerIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GarconKeyboardHandlerIvars]
    pub(crate) struct GarconKeyboardHandler;

    unsafe impl NSObjectProtocol for GarconKeyboardHandler {}

    unsafe impl WKScriptMessageHandler for GarconKeyboardHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            handle_keyboard_message(&self.ivars().app, message);
        }
    }
);

impl GarconKeyboardHandler {
    fn new(app: AppHandle, mtm: MainThreadMarker) -> Retained<Self> {
        let handler = mtm
            .alloc::<Self>()
            .set_ivars(GarconKeyboardHandlerIvars { app });
        // SAFETY: The main-thread NSObject subclass is initialized through its superclass.
        unsafe { objc2::msg_send![super(handler), init] }
    }
}

fn install_keyboard_message_handler(webview: &UIView, app: &AppHandle, mtm: MainThreadMarker) {
    // SAFETY: On the main thread, the receiver is a WKWebView returning its configuration.
    let configuration: Retained<WKWebViewConfiguration> =
        unsafe { objc2::msg_send![webview, configuration] };
    // SAFETY: The configuration returns its live user content controller on the main thread.
    let controller = unsafe { configuration.userContentController() };
    let handler = GarconKeyboardHandler::new(app.clone(), mtm);
    let name = NSString::from_str(KEYBOARD_MESSAGE_HANDLER);
    // SAFETY: The main-thread controller receives a valid protocol handler and unique name.
    unsafe {
        controller.removeScriptMessageHandlerForName(&name);
        controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &name);
    }
    KEYBOARD_HANDLER.with(|current| {
        *current.borrow_mut() = Some(handler);
    });
}

fn handle_keyboard_message(app: &AppHandle, message: &WKScriptMessage) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: WebKit delivers this message and its frame metadata on the main thread.
    let (body, frame) = unsafe { (message.body(), message.frameInfo()) };
    // SAFETY: The main-frame flag and request are read from WebKit's frame metadata.
    let (main_frame, request) = unsafe { (frame.isMainFrame(), frame.request()) };
    if !main_frame {
        return;
    }
    let Some(source) = request.URL().and_then(|url| url.absoluteString()) else {
        return;
    };
    let Ok(source) = Url::parse(&source.to_string()) else {
        return;
    };
    let active = match body
        .downcast_ref::<NSString>()
        .map(NSString::to_string)
        .as_deref()
    {
        Some("on") => true,
        Some("off") => false,
        _ => return,
    };
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return;
    };
    if host.attempt.is_some() || host.chooser_open || host.chooser_return_pending {
        return;
    }
    let Some((id, deployment)) = host
        .windows
        .iter()
        .next_back()
        .map(|(id, window)| (*id, window.deployment.clone()))
    else {
        return;
    };
    if crate::platform::is_reserved_launcher_origin(&source, app.config().build.dev_url.as_ref())
        || !deployment.allows(&source)
    {
        return;
    }
    host.steer_shortcut_generation += 1;
    let revision = host.steer_shortcut_generation;
    let capture = ActiveCapture {
        id,
        generation: host.generation,
        document_generation: host.document_generation,
    };
    drop(host);
    if idiom_is_ipad(mtm) {
        clear_main_input_assistant(app);
    }
    update_steer_shortcut(app, capture, revision, active);
}

fn install_keyboard_observers(app: &AppHandle, mtm: MainThreadMarker) {
    if !idiom_is_ipad(mtm) {
        return;
    }
    KEYBOARD_OBSERVERS.with(|observers| {
        if !observers.borrow().is_empty() {
            return;
        }
        let center = NSNotificationCenter::defaultCenter();
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: These immutable keyboard notification names are valid on the main thread.
        let names = unsafe {
            [
                UIKeyboardWillShowNotification,
                UIKeyboardWillChangeFrameNotification,
                UIKeyboardDidShowNotification,
            ]
        };
        for name in names {
            let app = app.clone();
            let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                let Some(_mtm) = MainThreadMarker::new() else {
                    return;
                };
                clear_main_input_assistant(&app);
            });
            // SAFETY: The named notifications use the main queue and a Send AppHandle block.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&queue),
                    &block,
                )
            };
            observers.borrow_mut().push(token);
        }
    });
}

fn install_key_command(controller: &UIViewController, app: &AppHandle, mtm: MainThreadMarker) {
    let selector = Sel::register(STEER_SELECTOR);
    if STEER_METHOD.get().is_none() {
        // SAFETY: On the main thread, the class is live and the IMP signature matches v@:@.
        let added = unsafe {
            let implementation: Imp = std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyObject, Sel, Option<&AnyObject>),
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
    // SAFETY: The main-thread selector has a matching optional object-argument method.
    let command = unsafe {
        UIKeyCommand::keyCommandWithInput_modifierFlags_action(
            &NSString::from_str("\r"),
            UIKeyModifierFlags::Control,
            selector,
            mtm,
        )
    };
    command.setWantsPriorityOverSystemBehavior(true);
    STEER_COMMAND.with(|current| {
        *current.borrow_mut() = Some(command);
    });
    STEER_ACTIVE.with(|active| active.set(false));
}

unsafe extern "C-unwind" fn handle_steer_or_submit(
    _receiver: &AnyObject,
    _selector: Sel,
    _sender: Option<&AnyObject>,
) {
    dispatch_steer_or_submit();
}

fn dispatch_steer_or_submit() {
    if !STEER_ACTIVE.with(Cell::get) {
        return;
    }
    let Some(app) = STEER_APP.get() else {
        return;
    };
    let host = app.state::<Host>();
    let Ok(host) = host.lock() else {
        return;
    };
    if host.attempt.is_some() || host.chooser_open || host.chooser_return_pending {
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

fn set_steer_shortcut_active(window: &WebviewWindow, active: bool) {
    if STEER_ACTIVE.with(Cell::get) == active {
        return;
    }
    let _ = window.with_webview(move |platform| {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns its live hosting UIViewController.
        let Some(controller) = (unsafe {
            Retained::<UIViewController>::retain(
                platform.view_controller().cast::<UIViewController>(),
            )
        }) else {
            return;
        };
        STEER_COMMAND.with(|current| {
            let current = current.borrow();
            let Some(command) = current.as_ref() else {
                return;
            };
            if active {
                controller.addKeyCommand(command);
            } else {
                controller.removeKeyCommand(command);
            }
            STEER_ACTIVE.with(|value| value.set(active));
        });
    });
}

fn defer_main(app: &AppHandle, task: impl FnOnce(AppHandle) + Send + 'static) {
    let handle = app.clone();
    let task_handle = handle.clone();
    drop(tauri::async_runtime::spawn(async move {
        let _ = handle.run_on_main_thread(move || task(task_handle));
    }));
}

pub(crate) fn handle_navigation(app: &AppHandle, url: &Url, dev_url: Option<&Url>) -> bool {
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return false;
    };
    match crate::platform::single_webview_navigation(
        host.active_deployment(),
        host.chooser_return_pending,
        url,
        dev_url,
    ) {
        SingleWebviewNavigation::Allow => true,
        SingleWebviewNavigation::Deny | SingleWebviewNavigation::Ready => false,
        SingleWebviewNavigation::ReturnToChooser => {
            let Some(generation) = host.stage_chooser_return() else {
                return false;
            };
            let Some(capture) = active_capture(&host) else {
                return false;
            };
            let Some(launcher) = launcher_url(dev_url) else {
                return false;
            };
            let restore_shortcut = STEER_ACTIVE.with(Cell::get);
            drop(host);
            navigate_to_launcher(app, capture, generation, launcher, restore_shortcut);
            false
        }
        SingleWebviewNavigation::Reload => {
            if host.chooser_return_pending {
                let generation = host.generation;
                host.cancel_chooser_return(generation);
            }
            host.generation += 1;
            let Some(capture) = active_capture(&host) else {
                return false;
            };
            let Some(deployment) = host.active_deployment().cloned() else {
                return false;
            };
            let restore_shortcut = STEER_ACTIVE.with(Cell::get);
            drop(host);
            let target = reload_target(app, &deployment);
            navigate_to_active(app, capture, target, restore_shortcut);
            false
        }
        SingleWebviewNavigation::PromptExternal => {
            let Some(capture) = active_capture(&host) else {
                return false;
            };
            drop(host);
            present_external_prompt(app, capture, url.clone());
            false
        }
    }
}

fn active_capture(host: &Switcher) -> Option<ActiveCapture> {
    host.windows.keys().next_back().map(|id| ActiveCapture {
        id: *id,
        generation: host.generation,
        document_generation: host.document_generation,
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

fn reload_target(app: &AppHandle, deployment: &Deployment) -> Url {
    app.get_webview_window("main")
        .and_then(|window| window.url().ok())
        .filter(|url| deployment.allows(url))
        .unwrap_or_else(|| deployment.url().clone())
}

fn navigate_to_launcher(
    app: &AppHandle,
    capture: ActiveCapture,
    generation: u64,
    launcher: Url,
    restore_shortcut: bool,
) {
    defer_main(app, move |app| {
        let valid = app.state::<Host>().lock().is_ok_and(|host| {
            host.chooser_return_pending
                && host.generation == generation
                && host.windows.contains_key(&capture.id)
        });
        if !valid {
            return;
        }
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        set_steer_shortcut_active(&window, false);
        if window.navigate(launcher).is_ok() {
            arm_chooser_return_timeout(&app, generation, restore_shortcut);
        } else {
            let _ = app
                .state::<Host>()
                .lock()
                .is_ok_and(|mut host| host.cancel_chooser_return(generation));
            if restore_shortcut {
                set_steer_shortcut_active(&window, true);
            }
        }
    });
}

fn arm_chooser_return_timeout(app: &AppHandle, generation: u64, restore_shortcut: bool) {
    let handle = app.clone();
    drop(tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let task_handle = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            let deployment = task_handle
                .state::<Host>()
                .lock()
                .ok()
                .and_then(|mut host| {
                    if host.cancel_chooser_return(generation) {
                        host.active_deployment().cloned()
                    } else {
                        None
                    }
                });
            if !restore_shortcut {
                return;
            }
            let Some(deployment) = deployment else {
                return;
            };
            let Some(window) = task_handle.get_webview_window("main") else {
                return;
            };
            if window.url().is_ok_and(|url| deployment.allows(&url)) {
                set_steer_shortcut_active(&window, true);
            }
        });
    }));
}

pub(crate) fn handle_page_load(
    app: &AppHandle,
    window: &WebviewWindow,
    payload: &tauri::webview::PageLoadPayload,
    dev_url: Option<&Url>,
) {
    if payload.event() != tauri::webview::PageLoadEvent::Started {
        return;
    }
    set_steer_shortcut_active(window, false);
    clear_main_input_assistant(app);
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return;
    };
    host.commit_document();
    if host.chooser_return_pending && crate::platform::is_local_launcher_url(payload.url(), dev_url)
    {
        let generation = host.generation;
        let _ = host.finalize_chooser_return(generation);
    }
}

fn navigate_to_active(
    app: &AppHandle,
    capture: ActiveCapture,
    target: Url,
    restore_shortcut: bool,
) {
    defer_main(app, move |app| {
        let valid = app.state::<Host>().lock().is_ok_and(|host| {
            !host.chooser_return_pending
                && host.generation == capture.generation
                && host.document_generation == capture.document_generation
                && host
                    .windows
                    .get(&capture.id)
                    .is_some_and(|window| window.deployment.allows(&target))
        });
        if !valid {
            return;
        }
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        set_steer_shortcut_active(&window, false);
        if window.navigate(target).is_err() && restore_shortcut {
            set_steer_shortcut_active(&window, true);
        }
    });
}

fn update_steer_shortcut(app: &AppHandle, capture: ActiveCapture, revision: u64, active: bool) {
    defer_main(app, move |app| {
        let current = app.state::<Host>().lock().is_ok_and(|host| {
            host.generation == capture.generation
                && host.document_generation == capture.document_generation
                && host.steer_shortcut_generation == revision
                && host.windows.contains_key(&capture.id)
        });
        if !current {
            return;
        }
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        if active {
            let eligible = {
                let host = app.state::<Host>();
                let Ok(host) = host.lock() else {
                    return;
                };
                if host.attempt.is_some() || host.chooser_open || host.chooser_return_pending {
                    return;
                }
                let Some(deployment) = host
                    .windows
                    .get(&capture.id)
                    .map(|window| window.deployment.clone())
                else {
                    return;
                };
                drop(host);
                window.url().is_ok_and(|url| deployment.allows(&url))
            };
            if !eligible {
                return;
            }
        }
        set_steer_shortcut_active(&window, active);
    });
}

fn external_target_is_current(app: &AppHandle, capture: ActiveCapture, target: &Url) -> bool {
    let host = app.state::<Host>();
    let Ok(host) = host.lock() else {
        return false;
    };
    if host.chooser_return_pending
        || host.generation != capture.generation
        || host.document_generation != capture.document_generation
    {
        return false;
    }
    let Some(deployment) = host
        .windows
        .get(&capture.id)
        .map(|window| window.deployment.clone())
    else {
        return false;
    };
    drop(host);
    let Some(current) = app
        .get_webview_window("main")
        .and_then(|window| window.url().ok())
    else {
        return false;
    };
    destination(&deployment, current.as_str(), target.as_str()).is_some()
}

fn present_external_prompt(app: &AppHandle, capture: ActiveCapture, target: Url) {
    if !external_target_is_current(app, capture, &target) {
        return;
    }
    defer_main(app, move |app| {
        if !external_target_is_current(&app, capture, &target) {
            return;
        }
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let handle = app.clone();
        let _ = window.with_webview(move |platform| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            // SAFETY: On the main thread, Tauri returns its live hosting UIViewController.
            let Some(controller) = (unsafe {
                Retained::<UIViewController>::retain(
                    platform.view_controller().cast::<UIViewController>(),
                )
            }) else {
                return;
            };
            if controller.presentedViewController().is_some() {
                return;
            }
            let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
                Some(&NSString::from_str("Open external link?")),
                Some(&NSString::from_str(target.as_str())),
                UIAlertControllerStyle::Alert,
                mtm,
            );
            let cancel = UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str("Cancel")),
                UIAlertActionStyle::Cancel,
                None,
                mtm,
            );
            let open_handle = handle.clone();
            let open_target = target.clone();
            let open_action = RcBlock::new(move |_action: NonNull<UIAlertAction>| {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                if !external_target_is_current(&open_handle, capture, &open_target) {
                    return;
                }
                let admitted = open_handle.state::<Host>().lock().is_ok_and(|mut host| {
                    !host.chooser_return_pending
                        && host.generation == capture.generation
                        && host.document_generation == capture.document_generation
                        && host.windows.contains_key(&capture.id)
                        && host.external_launch_gate.admit(Instant::now())
                });
                if admitted {
                    let _ = open_external_url(&open_target, mtm);
                }
            });
            let open = UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str("Open")),
                UIAlertActionStyle::Default,
                Some(&open_action),
                mtm,
            );
            alert.addAction(&cancel);
            alert.addAction(&open);
            controller.presentViewController_animated_completion(&alert, true, None);
        });
    });
}

fn open_external_url(url: &Url, mtm: MainThreadMarker) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Only external HTTP and HTTPS URLs can be opened.".into());
    }
    let url = NSURL::URLWithString(&NSString::from_str(url.as_str()))
        .ok_or("The external URL could not be opened.")?;
    let options = NSDictionary::<UIApplicationOpenExternalURLOptionsKey, AnyObject>::dictionary();
    // SAFETY: On the main thread, the options dictionary uses declared key and object types.
    unsafe {
        UIApplication::sharedApplication(mtm)
            .openURL_options_completionHandler(&url, &options, None)
    };
    Ok(())
}
