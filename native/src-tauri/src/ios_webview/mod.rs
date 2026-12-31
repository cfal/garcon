mod input;
mod lifecycle;
mod scenes;
use crate::{
    host::Host,
    platform::SingleWebviewNavigation,
    switcher::{ShortcutUpdate, SingleWebviewCapture as ActiveCapture, first_application_scene},
};
use block2::RcBlock;
use input::*;
pub(crate) use lifecycle::*;
use objc2::{
    AnyThread, ClassType, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class,
    ffi::class_addMethod,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel},
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSNotificationName, NSObject,
    NSObjectProtocol, NSOperationQueue, NSString, NSURL, NSUserActivity, NSValue,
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
    UIMenuUndoRedo, UIPressPhase, UIPressesEvent, UIScrollView, UITextInputAssistantItem, UITouch,
    UITouchPhase, UITouchType, UITraitCollection, UIUserInterfaceIdiom, UIUserInterfaceStyle,
    UIView, UIViewController, UIWindow,
};
use objc2_ui_kit::{
    UIScene, UISceneActivationRequestOptions, UISceneConnectionOptions,
    UISceneDidActivateNotification, UISceneSessionActivationRequest, UIWindowScene,
    UIWindowSceneSessionRoleApplication,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebViewConfiguration,
};
pub(crate) use scenes::*;
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    ptr::NonNull,
    sync::{OnceLock, atomic::Ordering},
    time::{Duration, Instant},
};
use std::{collections::HashMap, rc::Rc};
use tauri::{AppHandle, Manager, WebviewWindow};
use url::Url;

#[link(name = "GameController", kind = "framework")]
unsafe extern "C" {
    static GCKeyboardDidConnectNotification: &'static NSNotificationName;
    static GCKeyboardDidDisconnectNotification: &'static NSNotificationName;
}

const STEER_SELECTOR: &CStr = c"garconNativeSteerOrSubmit:";
const OBJECT_ACTION_ENCODING: &CStr = c"v@:@";
pub(crate) const WINDOW_MESSAGE_HANDLER: &str = "garconWindow";
pub(crate) const KEYBOARD_MESSAGE_HANDLER: &str = "garconKeyboard";
pub(crate) const APPEARANCE_MESSAGE_HANDLER: &str = "garconAppearance";
pub(crate) const POINTER_POLICY_MESSAGE_HANDLER: &str = "garconPointerPolicy";
const STEER_EVENT: &str = "window.dispatchEvent(new CustomEvent('garcon-native-key', { detail: { action: 'steer-or-submit' } }));";

static STEER_METHOD: OnceLock<()> = OnceLock::new();
static WINDOW_METHOD: OnceLock<()> = OnceLock::new();
static INPUT_ASSISTANT_SUPERCLASS: OnceLock<&'static AnyClass> = OnceLock::new();
static MENU_SUPERCLASS: OnceLock<&'static AnyClass> = OnceLock::new();

struct IosWindowState {
    label: String,
    epoch: u64,
    view: Retained<UIView>,
    app: AppHandle,
    intended_scene: RefCell<Option<Retained<UIWindowScene>>>,
    controller: Retained<UIViewController>,
    remote_document: Cell<bool>,
    keyboard_env: Cell<(bool, u32)>,
    bridge_script_hardware: Cell<Option<bool>>,
    pointer_passthrough_rects: RefCell<Option<Vec<[f64; 4]>>>,
    suppress_context_menu_until: Cell<Option<Instant>>,
    swallowed_steer_press: Cell<usize>,
    swallowed_secondary_touch: Cell<usize>,
    steer_command: RefCell<Option<Retained<UIKeyCommand>>>,
    steer_active: Cell<bool>,
    restore_pending: Cell<bool>,
}

thread_local! {
    static EVICTED_WINDOWS: RefCell<HashMap<String, Retained<UIWindow>>> = RefCell::default();
    static WINDOWS: RefCell<HashMap<String, Rc<IosWindowState>>> = RefCell::default();
    static KEYBOARD_OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn bridge_script(dev_url: Option<&Url>, can_close_window: bool) -> String {
    bridge_script_with_hardware(dev_url, can_close_window, hardware_keyboard_connected())
}

fn bridge_script_with_hardware(
    dev_url: Option<&Url>,
    can_close_window: bool,
    hardware_keyboard: bool,
) -> String {
    let dev_origin = if tauri::is_dev() {
        dev_url.map(|url| url.origin().ascii_serialization())
    } else {
        None
    };
    format!(
        "{}({});",
        include_str!("../../../shared/bridge/bridge.js"),
        serde_json::json!({
            "platform": "ios",
            "canCloseWindow": can_close_window,
            "hardwareKeyboardConnected": hardware_keyboard,
            "launcherOrigin": dev_origin
        })
    )
}

pub(crate) fn is_ipad() -> bool {
    MainThreadMarker::new().is_some_and(idiom_is_ipad)
}

fn idiom_is_ipad(mtm: MainThreadMarker) -> bool {
    UIDevice::currentDevice(mtm).userInterfaceIdiom() == UIUserInterfaceIdiom::Pad
}

pub(crate) fn install(
    window: &WebviewWindow,
    intended_scene: Retained<UIWindowScene>,
) -> tauri::Result<()> {
    let label = window.label().to_owned();
    let app = window.app_handle().clone();
    window.with_webview(move |platform| {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: On the main thread, Tauri returns a live WKWebView UIView subclass.
        let Some(webview) =
            (unsafe { Retained::<UIView>::retain(platform.inner().cast::<UIView>()) })
        else {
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
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let context = Rc::new(IosWindowState {
            app,
            intended_scene: RefCell::default(),
            label: label.clone(),
            epoch: NEXT.fetch_add(1, Ordering::Relaxed),
            view: webview,
            controller,
            remote_document: Cell::default(),
            keyboard_env: Cell::default(),
            bridge_script_hardware: Cell::default(),
            pointer_passthrough_rects: RefCell::default(),
            suppress_context_menu_until: Cell::default(),
            swallowed_steer_press: Cell::default(),
            swallowed_secondary_touch: Cell::default(),
            steer_command: RefCell::default(),
            steer_active: Cell::default(),
            restore_pending: Cell::new(true),
        });
        WINDOWS.with_borrow_mut(|windows| windows.insert(label, context));
    })?;
    let Some(context) = lookup(window.label()) else {
        return Err(tauri::Error::WindowNotFound);
    };
    let ctx = &*context;
    ctx.intended_scene.replace(Some(intended_scene));
    let app = ctx.app.clone();
    let webview = ctx.view.clone();
    let controller = ctx.controller.clone();
    let mtm = webview.mtm();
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
    install_input_assistant_method(&webview);
    clear_input_assistant(&webview);
    install_window_method(ctx);
    defer_main(ctx, &app, |ctx, _| install_window_method(ctx));
    install_launcher_background(&webview);
    install_keyboard_message_handler(ctx, &webview, mtm);
    install_keyboard_observers();
    install_key_command(ctx, &controller, mtm);
    let hidden = attach_scene(ctx, &app).is_none_or(|id| {
        ctx.lock().is_ok_and(|host| {
            host.root
                .selection
                .as_ref()
                .is_ok_and(|selection| selection.saved_scene(&id).is_some())
        })
    });
    if hidden {
        ctx.view.setHidden(true);
    }
    Ok(())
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

fn stop_view_loading(view: &UIView) {
    // SAFETY: The retained WKWebView receives stopLoading on the main thread.
    unsafe {
        let _: () = objc2::msg_send![view, stopLoading];
    }
}
fn is_loading(view: &UIView) -> bool {
    // SAFETY: The retained WKWebView exposes the Boolean isLoading property.
    unsafe { objc2::msg_send![view, isLoading] }
}
pub(crate) fn reveal_and_stop(app: &AppHandle, label: &str) {
    let label = label.to_owned();
    let _ = app.run_on_main_thread(move || {
        if let Some(ctx) = lookup(&label) {
            ctx.view.setHidden(false);
            stop_view_loading(&ctx.view);
        }
    });
}

fn defer_main(
    ctx: &IosWindowState,
    app: &AppHandle,
    task: impl FnOnce(&IosWindowState, AppHandle) + Send + 'static,
) {
    schedule(ctx, app, Duration::ZERO, task);
}
fn schedule(
    ctx: &IosWindowState,
    app: &AppHandle,
    delay: Duration,
    task: impl FnOnce(&IosWindowState, AppHandle) + Send + 'static,
) {
    let handle = app.clone();
    let label = ctx.label.clone();
    let epoch = ctx.epoch;
    drop(tauri::async_runtime::spawn(async move {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Some(ctx) = lookup_current(&label, epoch) {
                task(&ctx, app);
            }
        });
    }));
}

struct WindowGuard<'a> {
    root: std::sync::MutexGuard<'a, crate::switcher::Switcher>,
    label: &'a str,
}
impl std::ops::Deref for WindowGuard<'_> {
    type Target = crate::switcher::WindowState;
    fn deref(&self) -> &Self::Target {
        &self.root.ios_windows[self.label]
    }
}
impl std::ops::DerefMut for WindowGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.root
            .ios_windows
            .get_mut(self.label)
            .expect("Registered window held under lock")
    }
}
impl IosWindowState {
    fn window(&self) -> Option<WebviewWindow> {
        self.app.get_webview_window(&self.label)
    }
    fn window_scene(&self) -> Option<Retained<UIWindowScene>> {
        self.view.window()?.windowScene()
    }
    fn dev_url(&self) -> Option<&Url> {
        self.app.config().build.dev_url.as_ref()
    }
    fn dispatch_dom_event(&self, name: &str, detail: serde_json::Value) -> bool {
        self.window().is_some_and(|w| {
            w.eval(format!(
                "window.dispatchEvent(new CustomEvent('{name}', {{detail:{detail}}}))"
            ))
            .is_ok()
        })
    }
    fn lock(&self) -> Result<WindowGuard<'_>, ()> {
        let root = self.app.state::<Host>().inner().lock().map_err(|_| ())?;
        if !root.ios_windows.contains_key(&self.label) {
            return Err(());
        }
        Ok(WindowGuard {
            root,
            label: &self.label,
        })
    }
}

fn lock_reconciled(ctx: &IosWindowState) -> Option<WindowGuard<'_>> {
    let loading = Some(is_loading(&ctx.view));
    let mut host = ctx.lock().ok()?;
    if let Some(update) = host.reconcile_load_state(loading) {
        update_steer_shortcut(ctx, &ctx.app, update);
    }
    Some(host)
}
fn lookup_current(label: &str, epoch: u64) -> Option<Rc<IosWindowState>> {
    lookup(label).filter(|ctx| ctx.epoch == epoch)
}
fn lookup(label: &str) -> Option<Rc<IosWindowState>> {
    WINDOWS.with_borrow(|windows| windows.get(label).cloned())
}
fn contexts() -> Vec<Rc<IosWindowState>> {
    WINDOWS.with_borrow(|windows| windows.values().cloned().collect())
}
