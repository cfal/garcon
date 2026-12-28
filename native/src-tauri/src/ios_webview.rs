use crate::{
    host::Host,
    platform::SingleWebviewNavigation,
    switcher::{ShortcutUpdate, SingleWebviewCapture as ActiveCapture},
};
use block2::RcBlock;
use objc2::{
    ClassType, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class,
    ffi::class_addMethod,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel},
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSNotificationName, NSObject,
    NSObjectProtocol, NSOperationQueue, NSString, NSURL, NSValue,
};
use objc2_ui_kit::{
    NSLayoutConstraint, NSValueUIGeometryExtensions, UIAlertAction, UIAlertActionStyle,
    UIAlertController, UIAlertControllerStyle, UIApplication,
    UIApplicationDidBecomeActiveNotification, UIApplicationOpenExternalURLOptionsKey,
    UIApplicationWillResignActiveNotification, UIColor, UIDevice, UIEvent, UIEventButtonMask,
    UIEventType, UIKeyCommand, UIKeyModifierFlags, UIKeyboardDidChangeFrameNotification,
    UIKeyboardDidHideNotification, UIKeyboardFrameEndUserInfoKey, UIKeyboardHIDUsage,
    UIKeyboardWillChangeFrameNotification, UIKeyboardWillHideNotification,
    UIKeyboardWillShowNotification, UIMenuAutoFill, UIMenuBuilder, UIMenuFind, UIMenuFormat,
    UIMenuLearn, UIMenuLookup, UIMenuReplace, UIMenuShare, UIMenuSpeech, UIMenuSpelling,
    UIMenuStandardEdit, UIMenuSubstitutions, UIMenuSystem, UIMenuTextStyle, UIMenuTransformations,
    UIMenuUndoRedo, UIPressPhase, UIPressesEvent, UIScrollView, UITouch, UITouchPhase, UITouchType,
    UITraitCollection, UIUserInterfaceIdiom, UIUserInterfaceStyle, UIView, UIViewController,
    UIWindow,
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

#[link(name = "GameController", kind = "framework")]
unsafe extern "C" {
    static GCKeyboardDidConnectNotification: &'static NSNotificationName;
    static GCKeyboardDidDisconnectNotification: &'static NSNotificationName;
}

const STEER_SELECTOR: &CStr = c"garconNativeSteerOrSubmit:";
const OBJECT_ACTION_ENCODING: &CStr = c"v@:@";
pub(crate) const KEYBOARD_MESSAGE_HANDLER: &str = "garconKeyboard";
pub(crate) const APPEARANCE_MESSAGE_HANDLER: &str = "garconAppearance";
pub(crate) const POINTER_POLICY_MESSAGE_HANDLER: &str = "garconPointerPolicy";
const STEER_EVENT: &str = "window.dispatchEvent(new CustomEvent('garcon-native-key', { detail: { action: 'steer-or-submit' } }));";
static STEER_APP: OnceLock<AppHandle> = OnceLock::new();
static STEER_METHOD: OnceLock<()> = OnceLock::new();

static WINDOW_METHOD: OnceLock<()> = OnceLock::new();
static MENU_SUPERCLASS: OnceLock<&'static AnyClass> = OnceLock::new();

thread_local! {
    static MAIN_VIEW: RefCell<Option<Retained<UIView>>> = const { RefCell::new(None) };
    static REMOTE_DOCUMENT: Cell<bool> = const { Cell::new(false) };
    static KEYBOARD_ENV: Cell<(bool, u32)> = const { Cell::new((false, 0)) };
    static POINTER_PASSTHROUGH_RECTS: RefCell<Option<Vec<[f64; 4]>>> = const { RefCell::new(None) };
    static SUPPRESS_CONTEXT_MENU_UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
    static SWALLOWED_STEER_PRESS: Cell<usize> = const { Cell::new(0) };
    static SWALLOWED_SECONDARY_TOUCH: Cell<usize> = const { Cell::new(0) };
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
        let _ = STEER_APP.set(app.clone());
        MAIN_VIEW.set(Some(webview.clone()));
        scroll_view(&webview).setBounces(true);
        if let Some(parent) = webview.superview() {
            webview.setTranslatesAutoresizingMaskIntoConstraints(false);
            let guide = parent.keyboardLayoutGuide();
            guide.setFollowsUndockedKeyboard(false);
            guide.setUsesBottomSafeArea(false);
            let constraints = NSArray::from_retained_slice(&[
                webview
                    .topAnchor()
                    .constraintEqualToAnchor(&parent.topAnchor()),
                webview
                    .leadingAnchor()
                    .constraintEqualToAnchor(&parent.leadingAnchor()),
                webview
                    .trailingAnchor()
                    .constraintEqualToAnchor(&parent.trailingAnchor()),
                webview
                    .bottomAnchor()
                    .constraintEqualToAnchor(&guide.topAnchor()),
            ]);
            NSLayoutConstraint::activateConstraints(&constraints, mtm);
        }
        install_menu_method(&webview);
        install_window_method();
        defer_main(&app, |_| install_window_method());
        clear_input_assistant(&webview, mtm);
        install_launcher_background(&webview);
        install_keyboard_message_handler(&webview, &app, mtm);
        install_keyboard_observers(&app);
        // SAFETY: On the main thread, Tauri returns its live hosting UIViewController.
        let Some(controller) = (unsafe {
            Retained::<UIViewController>::retain(
                platform.view_controller().cast::<UIViewController>(),
            )
        }) else {
            return;
        };
        install_key_command(&controller, mtm);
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
    apply_background(webview, &background);
}

fn apply_background(webview: &UIView, color: &UIColor) {
    webview.setBackgroundColor(Some(color));
    if let Some(parent) = webview.superview() {
        parent.setBackgroundColor(Some(color));
    }
    // SAFETY: The installed view is a WKWebView and the UIColor lives through the call.
    unsafe {
        let _: () = objc2::msg_send![webview, setUnderPageBackgroundColor: Some(color)];
    }
}

fn scroll_view(view: &UIView) -> Retained<UIScrollView> {
    // SAFETY: The installed WKWebView exposes its UIScrollView through this property.
    unsafe { objc2::msg_send![view, scrollView] }
}

fn current_webview_url(view: &UIView) -> Option<Url> {
    // SAFETY: WKWebView.URL is a nullable NSURL on the main thread.
    let url: Option<Retained<NSURL>> = unsafe { objc2::msg_send![view, URL] };
    url.and_then(|url| url.absoluteString())
        .and_then(|value| Url::parse(&value.to_string()).ok())
}

fn main_view() -> Option<Retained<UIView>> {
    MAIN_VIEW.with_borrow(Clone::clone)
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

fn refresh_assistant() {
    if let Some(view) = main_view() {
        clear_input_assistant(&view, view.mtm());
    }
}

fn reset_input() {
    SWALLOWED_STEER_PRESS.set(0);
    SWALLOWED_SECONDARY_TOUCH.set(0);
}

fn reset_document(local: bool) {
    REMOTE_DOCUMENT.set(false);
    reset_input();
    POINTER_PASSTHROUGH_RECTS.set(None);
    SUPPRESS_CONTEXT_MENU_UNTIL.set(None);
    if local && let Some(view) = main_view() {
        install_launcher_background(&view);
    }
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
    for handler_name in [
        KEYBOARD_MESSAGE_HANDLER,
        APPEARANCE_MESSAGE_HANDLER,
        POINTER_POLICY_MESSAGE_HANDLER,
    ] {
        let name = NSString::from_str(handler_name);
        // SAFETY: The controller and handler are live on the main thread with a unique message name.
        unsafe {
            controller.removeScriptMessageHandlerForName(&name);
            controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &name);
        }
    }
    KEYBOARD_HANDLER.with(|current| {
        *current.borrow_mut() = Some(handler);
    });
}

fn handle_keyboard_message(app: &AppHandle, message: &WKScriptMessage) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: WebKit delivers this message and its frame metadata on the main thread.
    let (body, frame, name) = unsafe { (message.body(), message.frameInfo(), message.name()) };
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
    let name = name.to_string();
    if name != KEYBOARD_MESSAGE_HANDLER || payload == "environment" {
        let trusted = app.state::<Host>().lock().is_ok_and(|host| {
            host.is_trusted_active_message(main_frame, &source, app.config().build.dev_url.as_ref())
        });
        if !trusted {
            return;
        }
        match name.as_str() {
            APPEARANCE_MESSAGE_HANDLER => {
                if let Some([r, g, b]) = crate::switcher::parse_background_color(&payload)
                    && let Some(view) = main_view()
                {
                    let color = opaque_color(
                        f64::from(r) / 255.0,
                        f64::from(g) / 255.0,
                        f64::from(b) / 255.0,
                    );
                    apply_background(&view, &color);
                }
            }
            POINTER_POLICY_MESSAGE_HANDLER => update_pointer_policy(&payload),
            KEYBOARD_MESSAGE_HANDLER => publish_environment(app, None, true),
            _ => {}
        }
        return;
    }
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
    if let Some(update) = outcome.update.or(reconcile_update) {
        update_steer_shortcut(app, update);
    }
}

fn settled_software_height() -> Option<u32> {
    software_height(None)
}

fn software_height(notification: Option<&NSNotification>) -> Option<u32> {
    let parent = main_view()?.superview()?;
    let rect = if let Some(notification) = notification {
        let window = parent.window()?;
        // SAFETY: UIKit supplies a CGRect boxed in NSValue for the keyboard end-frame key.
        let frame = unsafe {
            let value = notification
                .userInfo()?
                .objectForKey(UIKeyboardFrameEndUserInfoKey)?;
            value.downcast_ref::<NSValue>()?.CGRectValue()
        };
        let in_window = window.convertRect_fromWindow(frame, None);
        parent.convertRect_fromView(in_window, Some(&window))
    } else {
        parent.keyboardLayoutGuide().layoutFrame()
    };
    let bounds = parent.bounds();
    let bottom = rect.max().y.min(bounds.max().y);
    let height = bottom - rect.min().y.max(bounds.min().y);
    let width = rect.max().x.min(bounds.max().x) - rect.min().x.max(bounds.min().x);
    Some(
        if height >= 80.0
            && width >= bounds.size.width * 0.85
            && (bounds.max().y - bottom).abs() <= 2.0
        {
            height.round() as u32
        } else {
            0
        },
    )
}

fn publish_environment(app: &AppHandle, height: Option<u32>, force: bool) {
    let hardware = AnyClass::get(c"GCKeyboard").is_some_and(|cls| {
        // SAFETY: The linked GameController framework exposes this nullable GCKeyboard class property.
        let keyboard: Option<Retained<AnyObject>> =
            unsafe { objc2::msg_send![cls, coalescedKeyboard] };
        keyboard.is_some()
    });
    let previous = KEYBOARD_ENV.get();
    let software = height.unwrap_or(previous.1);
    let current = (hardware, software);
    KEYBOARD_ENV.set(current);
    if REMOTE_DOCUMENT.get()
        && (force || current != previous)
        && let Some(window) = app.get_webview_window("main")
    {
        let detail = serde_json::json!({"hardwareConnected": hardware, "softwareHeight": software});
        let _ = window.eval(format!("window.dispatchEvent(new CustomEvent('garcon-native-keyboard-env', {{detail:{detail}}}))"));
    }
}

fn install_keyboard_observers(app: &AppHandle) {
    KEYBOARD_OBSERVERS.with(|observers| {
        if !observers.borrow().is_empty() {
            return;
        }
        let center = NSNotificationCenter::defaultCenter();
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: UIKit and GameController export immutable notification names for the application lifetime.
        let names = unsafe {
            [
                UIKeyboardWillShowNotification,
                UIKeyboardWillChangeFrameNotification,
                UIKeyboardDidChangeFrameNotification,
                UIKeyboardWillHideNotification,
                UIKeyboardDidHideNotification,
                UIApplicationDidBecomeActiveNotification,
                UIApplicationWillResignActiveNotification,
                GCKeyboardDidConnectNotification,
                GCKeyboardDidDisconnectNotification,
            ]
        };
        for name in names {
            let app = app.clone();
            let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
                if MainThreadMarker::new().is_none() {
                    return;
                }
                // SAFETY: The main queue notification is live during this observer callback.
                unsafe {
                    let notification = notification.as_ref();
                    let name = notification.name();
                    let showing = &*name == UIKeyboardWillShowNotification;
                    if showing || &*name == UIKeyboardWillChangeFrameNotification {
                        publish_environment(&app, software_height(Some(notification)), false);
                        if showing {
                            refresh_assistant();
                            defer_main(&app, |_| refresh_assistant());
                        }
                    } else if &*name == UIKeyboardWillHideNotification
                        || &*name == UIKeyboardDidHideNotification
                    {
                        publish_environment(&app, Some(0), false);
                    } else if &*name == UIApplicationWillResignActiveNotification {
                        reset_input();
                        SUPPRESS_CONTEXT_MENU_UNTIL.set(None);
                    } else if &*name == UIKeyboardDidChangeFrameNotification
                        || &*name == UIApplicationDidBecomeActiveNotification
                    {
                        publish_environment(&app, settled_software_height(), false);
                    } else {
                        publish_environment(&app, None, false);
                    }
                }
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

fn install_key_command(controller: &UIViewController, mtm: MainThreadMarker) {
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
                OBJECT_ACTION_ENCODING.as_ptr(),
            )
        };
        if !added.is_true() || STEER_METHOD.set(()).is_err() {
            return;
        }
    }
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

fn dispatch_steer_or_submit() -> bool {
    if !STEER_ACTIVE.with(Cell::get) {
        return false;
    }
    let Some(app) = STEER_APP.get() else {
        return false;
    };
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    let current = main_view().and_then(|view| current_webview_url(&view));
    let loading = webview_is_loading(&window);
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return false;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    let can_dispatch = host.can_dispatch_steer_shortcut(current.as_ref());
    drop(host);
    if let Some(update) = reconcile_update {
        update_steer_shortcut(app, update);
    }
    can_dispatch && window.eval(STEER_EVENT).is_ok()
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

pub(crate) fn handle_window_destroyed(app: &AppHandle) {
    MAIN_VIEW.set(None);
    reset_document(false);
    STEER_ACTIVE.set(false);
    STEER_COMMAND.set(None);
    KEYBOARD_HANDLER.set(None);
    KEYBOARD_ENV.set((false, 0));
    if let Ok(mut host) = app.state::<Host>().lock() {
        host.reset_single_webview_to_launcher();
    }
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
    reset_document(true);
    if let Some(view) = main_view() {
        clear_input_assistant(&view, view.mtm());
    }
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
        REMOTE_DOCUMENT.set(false);
        reset_input();
        if window.navigate(launcher).is_ok() {
            arm_chooser_return_timeout(&app, generation, capture.document_generation);
        } else if let Some(desired) = app.state::<Host>().lock().ok().and_then(|mut host| {
            host.cancel_chooser_return(generation, capture.document_generation)
        }) {
            resume_remote_input(&window, desired);
        }
    });
}

fn resume_remote_input(window: &WebviewWindow, desired: bool) {
    REMOTE_DOCUMENT.set(true);
    publish_environment(window.app_handle(), None, true);
    set_steer_shortcut_active(window, desired);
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
                resume_remote_input(&window, desired);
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
    install_window_method();
    let local_launcher = crate::platform::is_local_launcher_url(payload.url(), dev_url);
    if payload.event() == tauri::webview::PageLoadEvent::Finished {
        if !local_launcher {
            publish_environment(app, None, true);
        }
        return;
    }
    set_steer_shortcut_active(window, false);
    reset_document(local_launcher);
    if let Some(view) = main_view() {
        clear_input_assistant(&view, view.mtm());
    }
    let host = app.state::<Host>();
    let Ok(mut host) = host.lock() else {
        return;
    };
    let outcome = host.handle_committed_page_load(payload.url(), dev_url);
    let remote = !local_launcher && host.is_trusted_active_message(true, payload.url(), dev_url);
    drop(host);
    REMOTE_DOCUMENT.set(remote);
    if remote {
        publish_environment(app, None, true);
    }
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

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum PointerPolicy {
    Rects {
        rects: Option<Vec<[f64; 4]>>,
    },
    SuppressMenu {
        #[serde(rename = "durationMs")]
        duration_ms: u64,
    },
}

fn update_pointer_policy(payload: &str) {
    match serde_json::from_str(payload) {
        Ok(PointerPolicy::Rects { rects }) => {
            POINTER_PASSTHROUGH_RECTS.set(rects.map(|rects| {
                rects
                    .into_iter()
                    .filter(|rect| {
                        rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0
                    })
                    .take(64)
                    .collect()
            }));
        }
        Ok(PointerPolicy::SuppressMenu { duration_ms }) => {
            let duration = Duration::from_millis(duration_ms.clamp(1, 1000));
            SUPPRESS_CONTEXT_MENU_UNTIL.set(Some(Instant::now() + duration));
        }
        Err(_) => {}
    }
}

fn install_menu_method(view: &UIView) {
    let class = view.class();
    let Some(parent) = class.superclass() else {
        return;
    };
    if std::ptr::eq(class, UIView::class()) || MENU_SUPERCLASS.get().is_some() {
        return;
    }
    // SAFETY: The live WebKit subclass inherits the v@:@ responder method with a menu builder argument.
    let added = unsafe {
        let implementation = std::mem::transmute::<
            unsafe extern "C-unwind" fn(&UIView, Sel, &ProtocolObject<dyn UIMenuBuilder>),
            Imp,
        >(build_menu);
        class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            Sel::register(c"buildMenuWithBuilder:"),
            implementation,
            OBJECT_ACTION_ENCODING.as_ptr(),
        )
    };
    if added.is_true() {
        let _ = MENU_SUPERCLASS.set(parent);
    }
}

unsafe extern "C-unwind" fn build_menu(
    this: &UIView,
    _: Sel,
    builder: &ProtocolObject<dyn UIMenuBuilder>,
) {
    let Some(&parent) = MENU_SUPERCLASS.get() else {
        return;
    };
    // SAFETY: The registered view's superclass implements the public UIResponder method.
    unsafe {
        let _: () = objc2::msg_send![super(this, parent), buildMenuWithBuilder: builder];
    }
    if SUPPRESS_CONTEXT_MENU_UNTIL
        .get()
        .is_some_and(|until| Instant::now() <= until)
        && std::ptr::eq(
            &*builder.system(),
            &*UIMenuSystem::contextSystem(this.mtm()),
        )
    {
        SUPPRESS_CONTEXT_MENU_UNTIL.take();
        // SAFETY: UIKit exports these immutable menu identifiers for the process lifetime.
        let identifiers = unsafe {
            [
                UIMenuStandardEdit,
                UIMenuLookup,
                UIMenuShare,
                UIMenuReplace,
                UIMenuFormat,
                UIMenuTextStyle,
                UIMenuSpeech,
                UIMenuAutoFill,
                UIMenuLearn,
                UIMenuSpelling,
                UIMenuSubstitutions,
                UIMenuTransformations,
                UIMenuFind,
                UIMenuUndoRedo,
            ]
        };
        for identifier in identifiers {
            builder.removeMenuForIdentifier(identifier);
        }
    }
}

fn install_window_method() {
    let Some(window) = main_view().and_then(|view| view.window()) else {
        return;
    };
    let class = window.class();
    if std::ptr::eq(class, UIWindow::class()) {
        return;
    }
    WINDOW_METHOD.get_or_init(|| {
        // SAFETY: Only the app window subclass receives this v@:@ override of UIWindow.sendEvent:.
        unsafe {
            let implementation = std::mem::transmute::<
                unsafe extern "C-unwind" fn(&UIWindow, Sel, &UIEvent),
                Imp,
            >(send_event);
            class_addMethod(
                class as *const AnyClass as *mut AnyClass,
                Sel::register(c"sendEvent:"),
                implementation,
                OBJECT_ACTION_ENCODING.as_ptr(),
            );
        }
    });
}

unsafe extern "C-unwind" fn send_event(this: &UIWindow, _: Sel, event: &UIEvent) {
    let object: &AnyObject = event;
    let presses = object.downcast_ref::<UIPressesEvent>();
    if (presses.is_some() || event.r#type() == UIEventType::Touches)
        && let Some(view) = main_view()
        && view
            .window()
            .is_some_and(|window| std::ptr::eq(&*window, this))
    {
        let consumed = match presses {
            Some(presses) => consume_return(this, presses),
            None => consume_secondary(this, &view, event),
        };
        if consumed {
            return;
        }
    }
    // SAFETY: This callback is installed on a UIWindow subclass with the original UIEvent argument.
    unsafe {
        let _: () = objc2::msg_send![super(this, UIWindow::class()), sendEvent: event];
    }
}

fn unobstructed(window: &UIWindow) -> bool {
    window
        .rootViewController()
        .is_some_and(|controller| controller.presentedViewController().is_none())
}

fn consume_return(window: &UIWindow, event: &UIPressesEvent) -> bool {
    let presses = event.allPresses().allObjects();
    let swallowed = SWALLOWED_STEER_PRESS.get();
    let mut tracked_phase = None;
    let mut candidate = None;
    let mut mixed = false;
    for index in 0..presses.count() {
        let press = presses.objectAtIndex(index);
        let phase = press.phase();
        let address = Retained::as_ptr(&press) as usize;
        if address == swallowed {
            tracked_phase = Some(phase);
            continue;
        }
        if !matches!(
            phase,
            UIPressPhase::Began | UIPressPhase::Ended | UIPressPhase::Cancelled
        ) {
            continue;
        }
        let Some(key) = press.key(window.mtm()) else {
            mixed = true;
            continue;
        };
        match key.keyCode() {
            UIKeyboardHIDUsage::KeyboardReturnOrEnter | UIKeyboardHIDUsage::KeypadEnter => {
                let mask = UIKeyModifierFlags::Control
                    | UIKeyModifierFlags::Shift
                    | UIKeyModifierFlags::Alternate
                    | UIKeyModifierFlags::Command;
                if phase == UIPressPhase::Began
                    && key.modifierFlags() & mask == UIKeyModifierFlags::Control
                {
                    candidate = Some(address);
                } else {
                    mixed = true;
                }
            }
            _ => mixed = true,
        }
    }
    if let Some(phase) = tracked_phase {
        return match phase {
            UIPressPhase::Ended | UIPressPhase::Cancelled => {
                SWALLOWED_STEER_PRESS.set(0);
                !mixed
            }
            UIPressPhase::Changed | UIPressPhase::Began => !mixed,
            _ => false,
        };
    }
    SWALLOWED_STEER_PRESS.set(0);
    if let Some(address) = candidate
        && !mixed
        && STEER_ACTIVE.get()
        && unobstructed(window)
        && dispatch_steer_or_submit()
    {
        SWALLOWED_STEER_PRESS.set(address);
        return true;
    }
    false
}

fn consume_secondary(window: &UIWindow, view: &UIView, event: &UIEvent) -> bool {
    let swallowed = SWALLOWED_SECONDARY_TOUCH.get();
    let Some(touches) = event.allTouches().filter(|touches| touches.count() != 0) else {
        SWALLOWED_SECONDARY_TOUCH.set(0);
        return false;
    };
    if swallowed != 0 || touches.count() != 1 {
        let all = touches.allObjects();
        let mut matched_phase = None;
        let mut all_other_stationary = true;
        for index in 0..all.count() {
            let touch = all.objectAtIndex(index);
            let phase = touch.phase();
            if Retained::as_ptr(&touch) as usize == swallowed {
                matched_phase = Some(phase);
            } else {
                all_other_stationary &= phase == UITouchPhase::Stationary;
                if touches.count() > 1 && phase == UITouchPhase::Began {
                    SUPPRESS_CONTEXT_MENU_UNTIL.set(None);
                }
            }
        }
        if let Some(phase) = matched_phase {
            if matches!(phase, UITouchPhase::Ended | UITouchPhase::Cancelled) {
                SWALLOWED_SECONDARY_TOUCH.set(0);
                return all_other_stationary;
            }
            return touches.count() == 1;
        }
        SWALLOWED_SECONDARY_TOUCH.set(0);
        if touches.count() != 1 {
            return false;
        }
    }
    let Some(touch) = touches.anyObject() else {
        return false;
    };
    if touch.phase() != UITouchPhase::Began {
        return false;
    }
    if touch.r#type() == UITouchType::IndirectPointer
        && dispatch_secondary(window, view, event, &touch)
    {
        SWALLOWED_SECONDARY_TOUCH.set(Retained::as_ptr(&touch) as usize);
        return true;
    }
    SUPPRESS_CONTEXT_MENU_UNTIL.set(None);
    false
}

fn dispatch_secondary(window: &UIWindow, view: &UIView, event: &UIEvent, touch: &UITouch) -> bool {
    let flags = event.modifierFlags();
    let control = flags.contains(UIKeyModifierFlags::Control);
    let alternate = flags.contains(UIKeyModifierFlags::Alternate);
    let command = flags.contains(UIKeyModifierFlags::Command);
    let secondary = event.buttonMask() == UIEventButtonMask::Secondary
        || (event.buttonMask() == UIEventButtonMask::Primary && control && !alternate && !command);
    if !secondary || !REMOTE_DOCUMENT.get() || !unobstructed(window) {
        return false;
    }
    let Some(app) = STEER_APP.get() else {
        return false;
    };
    let Some(remote) = app.get_webview_window("main") else {
        return false;
    };
    let Some(source) = current_webview_url(view) else {
        return false;
    };
    let scroll = scroll_view(view);
    if !(-0.01..=0.01).contains(&(scroll.zoomScale() - scroll.minimumZoomScale())) {
        return false;
    }
    if !app.state::<Host>().lock().is_ok_and(|host| {
        !host.chooser_return_pending
            && host.reload_pending.is_none()
            && host.is_trusted_active_message(true, &source, app.config().build.dev_url.as_ref())
    }) {
        return false;
    }
    let point = touch.locationInView(Some(view));
    let (x, y) = (point.x, point.y);
    let bounds = view.bounds();
    if !(bounds.min().x..bounds.max().x).contains(&x)
        || !(bounds.min().y..bounds.max().y).contains(&y)
        || POINTER_PASSTHROUGH_RECTS.with_borrow(|policy| {
            policy.as_ref().is_none_or(|rects| {
                rects.iter().any(|&[left, top, w, h]| {
                    (left..left + w).contains(&x) && (top..top + h).contains(&y)
                })
            })
        })
    {
        return false;
    }
    let detail = serde_json::json!({
        "x": x, "y": y, "ctrlKey": control, "altKey": alternate,
        "shiftKey": flags.contains(UIKeyModifierFlags::Shift), "metaKey": command,
    });
    let script = format!(
        "window.dispatchEvent(new CustomEvent('garcon-native-contextmenu', {{detail:{detail}}}))"
    );
    remote.eval(script).is_ok()
}
