use crate::{
    host::Host,
    platform::SingleWebviewNavigation,
    switcher::{ShortcutUpdate, SingleWebviewCapture as ActiveCapture},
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
    UIApplicationOpenExternalURLOptionsKey, UIColor, UIDevice, UIKeyCommand, UIKeyModifierFlags,
    UIKeyboardDidShowNotification, UIKeyboardWillChangeFrameNotification,
    UIKeyboardWillShowNotification, UITraitCollection, UIUserInterfaceIdiom, UIUserInterfaceStyle,
    UIView, UIViewController,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebViewConfiguration,
};
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    ptr::NonNull,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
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
        install_launcher_background(&webview);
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

fn opaque_color(red: f64, green: f64, blue: f64) -> Retained<UIColor> {
    UIColor::colorWithRed_green_blue_alpha(red, green, blue, 1.0)
}

fn install_launcher_background(webview: &UIView) {
    let light = opaque_color(244.0 / 255.0, 246.0 / 255.0, 249.0 / 255.0);
    let dark = opaque_color(20.0 / 255.0, 23.0 / 255.0, 25.0 / 255.0);
    let provider = RcBlock::new(move |traits: NonNull<UITraitCollection>| {
        // SAFETY: UIKit invokes the dynamic provider with a live trait collection.
        let is_dark = unsafe { traits.as_ref().userInterfaceStyle() } == UIUserInterfaceStyle::Dark;
        let color = if is_dark { &dark } else { &light };
        NonNull::from(&**color)
    });
    // SAFETY: The provider returns colors retained by the block for its entire lifetime.
    let background = unsafe { UIColor::colorWithDynamicProvider(&provider) };
    webview.setBackgroundColor(Some(&background));
    if let Some(parent) = webview.superview() {
        parent.setBackgroundColor(Some(&background));
    }
}

fn clear_input_assistant(webview: &UIView, mtm: MainThreadMarker) {
    if !idiom_is_ipad(mtm) {
        return;
    }
    let item = webview.inputAssistantItem();
    if !item.leadingBarButtonGroups().is_empty() {
        item.setLeadingBarButtonGroups(&NSArray::new());
    }
    if !item.trailingBarButtonGroups().is_empty() {
        item.setTrailingBarButtonGroups(&NSArray::new());
    }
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

pub(crate) fn stop_loading(window: &WebviewWindow) {
    let _ = window.with_webview(move |platform| {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns a live WKWebView UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
            return;
        };
        // SAFETY: The main-thread WKWebView receives the public stopLoading selector.
        unsafe {
            let _: () = objc2::msg_send![&*webview, stopLoading];
        }
    });
}

fn webview_is_loading(window: &WebviewWindow) -> Option<bool> {
    let result = Arc::new(AtomicU8::new(0));
    let observed = result.clone();
    let _ = window.with_webview(move |platform| {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns a live WKWebView UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
            return;
        };
        // SAFETY: The main-thread WKWebView returns its public Boolean isLoading property.
        let loading: bool = unsafe { objc2::msg_send![&*webview, isLoading] };
        observed.store(if loading { 2 } else { 1 }, Ordering::Release);
    });
    match result.load(Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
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
    let Some(payload) = body.downcast_ref::<NSString>().map(NSString::to_string) else {
        return;
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let loading = webview_is_loading(&window);
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    let outcome = host.keyboard_message(
        main_frame,
        &payload,
        &source,
        app.config().build.dev_url.as_ref(),
    );
    drop(host);
    if outcome.accepted && idiom_is_ipad(mtm) {
        clear_main_input_assistant(app);
    }
    if let Some(update) = outcome.update.or(reconcile_update) {
        update_steer_shortcut(app, update);
    }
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
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let current = window.url().ok();
    let loading = webview_is_loading(&window);
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    let can_dispatch = host.can_dispatch_steer_shortcut(current.as_ref());
    drop(host);
    if let Some(update) = reconcile_update {
        update_steer_shortcut(app, update);
    }
    if !can_dispatch {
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
    let window = app.get_webview_window("main");
    let current = if crate::platform::is_local_launcher_url(url, dev_url) {
        None
    } else {
        window.as_ref().and_then(|window| window.url().ok())
    };
    let loading = window.as_ref().and_then(webview_is_loading);
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return false;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    match crate::platform::single_webview_navigation(
        host.active_deployment(),
        host.chooser_return_pending,
        host.attempt.is_some(),
        url,
        dev_url,
    ) {
        SingleWebviewNavigation::Allow => {
            host.note_in_mount_navigation(current.as_ref(), url);
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(app, update);
            }
            true
        }
        SingleWebviewNavigation::Deny | SingleWebviewNavigation::Ready => {
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(app, update);
            }
            false
        }
        SingleWebviewNavigation::ReturnToChooser => {
            let Some(generation) = host.stage_chooser_return() else {
                return false;
            };
            let Some(capture) = host.active_capture() else {
                return false;
            };
            let Some(launcher) = launcher_url(dev_url) else {
                return false;
            };
            drop(host);
            navigate_to_launcher(app, capture, generation, launcher);
            false
        }
        SingleWebviewNavigation::Reload => {
            let Some(target) = host.reload_target(current.as_ref()) else {
                return false;
            };
            let Some(capture) = host.start_reload(target.clone()) else {
                return false;
            };
            drop(host);
            navigate_to_active(app, capture, target);
            false
        }
        SingleWebviewNavigation::PromptExternal => {
            let Some(capture) = host.active_capture() else {
                return false;
            };
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(app, update);
            }
            present_external_prompt(app, capture, url.clone());
            false
        }
    }
}

fn launcher_url(dev_url: Option<&Url>) -> Option<Url> {
    if tauri::is_dev()
        && let Some(dev_url) = dev_url
    {
        return Some(dev_url.clone());
    }
    Url::parse("tauri://localhost/").ok()
}

pub(crate) fn handle_content_process_terminate(webview: &tauri::Webview) {
    if webview.label() != "main" {
        return;
    }
    let app = webview.app_handle();
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let host_state = app.state::<Host>();
    let Ok(mut host) = host_state.lock() else {
        return;
    };
    let (generation, document_generation) = host.reset_single_webview_to_launcher();
    drop(host);
    set_steer_shortcut_active(&window, false);
    let Some(launcher) = launcher_url(app.config().build.dev_url.as_ref()) else {
        return;
    };
    defer_main(app, move |app| {
        let valid = app.state::<Host>().lock().is_ok_and(|host| {
            host.termination_recovery_is_current(generation, document_generation)
        });
        if !valid {
            return;
        }
        clear_main_input_assistant(&app);
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.navigate(launcher);
        }
    });
}

fn navigate_to_launcher(app: &AppHandle, capture: ActiveCapture, generation: u64, launcher: Url) {
    defer_main(app, move |app| {
        let valid = app.state::<Host>().lock().is_ok_and(|host| {
            host.chooser_return_pending
                && host.generation == generation
                && host.document_generation == capture.document_generation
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
            arm_chooser_return_timeout(&app, generation, capture.document_generation);
        } else if let Some(desired) = app.state::<Host>().lock().ok().and_then(|mut host| {
            host.cancel_chooser_return(generation, capture.document_generation)
        }) {
            set_steer_shortcut_active(&window, desired);
        }
    });
}

fn arm_chooser_return_timeout(app: &AppHandle, generation: u64, document_generation: u64) {
    let handle = app.clone();
    drop(tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let task_handle = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            let desired = task_handle
                .state::<Host>()
                .lock()
                .ok()
                .and_then(|mut host| host.cancel_chooser_return(generation, document_generation));
            if let Some(desired) = desired
                && let Some(window) = task_handle.get_webview_window("main")
            {
                set_steer_shortcut_active(&window, desired);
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
    let outcome = host.handle_committed_page_load(payload.url(), dev_url);
    let local_launcher = crate::platform::is_local_launcher_url(payload.url(), dev_url);
    drop(host);
    if outcome.return_to_launcher
        && let Some(launcher) = launcher_url(dev_url)
    {
        navigate_back_to_launcher(app, launcher);
    }
    if (outcome.refresh_launcher && !outcome.return_to_launcher) || local_launcher {
        emit_chooser_update(app);
    }
}

fn navigate_back_to_launcher(app: &AppHandle, launcher: Url) {
    defer_main(app, move |app| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.navigate(launcher);
        }
    });
}

fn emit_chooser_update(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval(format!(
            "window.dispatchEvent(new Event('{}'));",
            crate::switcher::CHOOSER_UPDATE_EVENT
        ));
    }
}

pub(crate) fn arm_connection_timeout(app: &AppHandle, id: u64, generation: u64) {
    let handle = app.clone();
    drop(tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let task_handle = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            let timed_out = task_handle
                .state::<Host>()
                .lock()
                .is_ok_and(|mut host| host.timeout_single_webview_attempt(id, generation));
            if timed_out {
                if let Some(window) = task_handle.get_webview_window("main") {
                    stop_loading(&window);
                }
                emit_chooser_update(&task_handle);
            }
        });
    }));
}

fn navigate_to_active(app: &AppHandle, capture: ActiveCapture, target: Url) {
    defer_main(app, move |app| {
        let valid = app.state::<Host>().lock().is_ok_and(|host| {
            host.reload_pending.is_some()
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
        if window.navigate(target).is_ok() {
            let dispatched = app.state::<Host>().lock().is_ok_and(|mut host| {
                host.mark_reload_dispatched(capture.generation, capture.document_generation)
            });
            if dispatched {
                arm_reload_timeout(&app, capture.generation, capture.document_generation);
            }
        } else if let Some(desired) = app.state::<Host>().lock().ok().and_then(|mut host| {
            host.cancel_reload(capture.generation, capture.document_generation)
        }) {
            set_steer_shortcut_active(&window, desired);
        }
    });
}

fn arm_reload_timeout(app: &AppHandle, generation: u64, document_generation: u64) {
    let handle = app.clone();
    drop(tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let task_handle = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            let Some(window) = task_handle.get_webview_window("main") else {
                return;
            };
            let loading = webview_is_loading(&window);
            let host_state = task_handle.state::<Host>();
            let Ok(mut host) = host_state.lock() else {
                return;
            };
            if let Some(update) = host.reconcile_load_state(loading) {
                drop(host);
                update_steer_shortcut(&task_handle, update);
                return;
            }
            let desired = host.cancel_reload(generation, document_generation);
            drop(host);
            if let Some(desired) = desired {
                stop_loading(&window);
                set_steer_shortcut_active(&window, desired);
            }
        });
    }));
}

fn update_steer_shortcut(app: &AppHandle, update: ShortcutUpdate) {
    defer_main(app, move |app| {
        let current = app
            .state::<Host>()
            .lock()
            .is_ok_and(|host| host.shortcut_update_is_current(update));
        if !current {
            return;
        }
        if let Some(window) = app.get_webview_window("main") {
            set_steer_shortcut_active(&window, update.active);
        }
    });
}

fn external_target_is_current(app: &AppHandle, capture: ActiveCapture, target: &Url) -> bool {
    app.state::<Host>()
        .lock()
        .is_ok_and(|host| host.external_destination(capture, target).is_some())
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
                let admitted = open_handle.state::<Host>().lock().is_ok_and(|mut host| {
                    host.external_destination(capture, &open_target).is_some()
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
