use crate::{
    host::Host,
    platform::SingleWebviewNavigation,
    switcher::{
        ChooserOrigin, PendingChooserOpeners, ShortcutUpdate,
        SingleWebviewCapture as ActiveCapture, first_application_scene,
    },
};
use block2::RcBlock;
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
    UIMenuUndoRedo, UIPressPhase, UIPressesEvent, UIScrollView, UITouch, UITouchPhase, UITouchType,
    UITraitCollection, UIUserInterfaceIdiom, UIUserInterfaceStyle, UIView, UIViewController,
    UIWindow,
};
use objc2_ui_kit::{
    UIScene, UISceneActivationRequestOptions, UISceneConnectionOptions,
    UISceneDidActivateNotification, UISceneSessionActivationRequest, UIWindowScene,
    UIWindowSceneSessionRoleApplication,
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
static STEER_APP: OnceLock<AppHandle> = OnceLock::new();
static STEER_METHOD: OnceLock<()> = OnceLock::new();

static WINDOW_METHOD: OnceLock<()> = OnceLock::new();
static MENU_SUPERCLASS: OnceLock<&'static AnyClass> = OnceLock::new();

struct IosWindowState {
    label: String,
    epoch: u64,
    view: Retained<UIView>,
    controller_ptr: usize,
    controller: Retained<UIViewController>,
    remote_document: Cell<bool>,
    keyboard_env: Cell<(bool, u32)>,
    pointer_passthrough_rects: RefCell<Option<Vec<[f64; 4]>>>,
    suppress_context_menu_until: Cell<Option<Instant>>,
    swallowed_steer_press: Cell<usize>,
    swallowed_secondary_touch: Cell<usize>,
    steer_command: RefCell<Option<Retained<UIKeyCommand>>>,
    steer_active: Cell<bool>,
    restore_pending: Cell<bool>,
}

thread_local! {
    static PENDING_CHOOSER_OPENERS: RefCell<PendingChooserOpeners> = RefCell::default();
    static INTENDED_SCENES: RefCell<HashMap<String,Retained<UIWindowScene>>> = RefCell::default();
 static WINDOWS:RefCell<HashMap<String,Rc<IosWindowState>>>=RefCell::new(HashMap::new());
    static KEYBOARD_OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn bridge_script(dev_url: Option<&Url>, can_close_window: bool) -> String {
    let dev_origin = if tauri::is_dev() {
        dev_url.map(|url| url.origin().ascii_serialization())
    } else {
        None
    };
    let dev_origin = serde_json::to_string(&dev_origin).unwrap_or_else(|_| "null".into());
    format!(
        "{}(false, true, {dev_origin}, {can_close_window});",
        include_str!("../bridge.js")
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
    intended_scene: Option<Retained<UIWindowScene>>,
) -> tauri::Result<()> {
    let label = window.label().to_owned();
    let app = window.app_handle().clone();
    if let Some(target) = intended_scene {
        INTENDED_SCENES.with_borrow_mut(|scenes| scenes.insert(label.clone(), target));
    }
    let result = window.with_webview(move |platform| {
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
            label: label.clone(),
            epoch: NEXT.fetch_add(1, Ordering::Relaxed),
            view: webview.clone(),
            controller: controller.clone(),
            controller_ptr: Retained::as_ptr(&controller) as usize,
            remote_document: Cell::default(),
            keyboard_env: Cell::default(),
            pointer_passthrough_rects: RefCell::default(),
            suppress_context_menu_until: Cell::default(),
            swallowed_steer_press: Cell::default(),
            swallowed_secondary_touch: Cell::default(),
            steer_command: RefCell::default(),
            steer_active: Cell::default(),
            restore_pending: Cell::new(true),
        });
        WINDOWS.with_borrow_mut(|windows| windows.insert(label, context.clone()));
        let ctx = &*context;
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
        install_window_method(ctx);
        defer_main(ctx, &app, |ctx, _| install_window_method(ctx));
        clear_input_assistant(&webview, mtm);
        install_launcher_background(&webview);
        install_keyboard_message_handler(ctx, &webview, &app, mtm);
        install_keyboard_observers(&app);
        install_key_command(ctx, &controller, mtm);
        let hidden = attach_scene(ctx, &app).is_none_or(|id| {
            ctx.lock(&app).is_ok_and(|host| {
                host.root
                    .selection
                    .as_ref()
                    .is_ok_and(|selection| selection.saved_scene(&id).is_some())
            })
        });
        if hidden {
            ctx.view.setHidden(true);
        }
    });
    if result.is_err() {
        INTENDED_SCENES.with_borrow_mut(|scenes| scenes.remove(window.label()));
    }
    result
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

fn refresh_assistant(ctx: &IosWindowState) {
    clear_input_assistant(&ctx.view, ctx.view.mtm());
}

fn reset_input(ctx: &IosWindowState) {
    ctx.swallowed_steer_press.set(0);
    ctx.swallowed_secondary_touch.set(0);
}

fn reset_document(ctx: &IosWindowState, local: bool) {
    ctx.remote_document.set(false);
    reset_input(ctx);
    ctx.pointer_passthrough_rects.replace(None);
    ctx.suppress_context_menu_until.set(None);
    if local {
        install_launcher_background(&ctx.view);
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
    label: String,
    epoch: u64,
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
            if let Some(ctx) =
                lookup(&self.ivars().label).filter(|ctx| ctx.epoch == self.ivars().epoch)
            {
                handle_keyboard_message(&ctx, &self.ivars().app, message);
            }
        }
    }
);

impl GarconKeyboardHandler {
    fn new(ctx: &IosWindowState, app: AppHandle, mtm: MainThreadMarker) -> Retained<Self> {
        let handler = mtm.alloc::<Self>().set_ivars(GarconKeyboardHandlerIvars {
            app,
            label: ctx.label.clone(),
            epoch: ctx.epoch,
        });
        // SAFETY: The main-thread NSObject subclass is initialized through its superclass.
        unsafe { objc2::msg_send![super(handler), init] }
    }
}

fn install_keyboard_message_handler(
    ctx: &IosWindowState,
    webview: &UIView,
    app: &AppHandle,
    mtm: MainThreadMarker,
) {
    // SAFETY: On the main thread, the receiver is a WKWebView returning its configuration.
    let configuration: Retained<WKWebViewConfiguration> =
        unsafe { objc2::msg_send![webview, configuration] };
    // SAFETY: The configuration returns its live user content controller on the main thread.
    let controller = unsafe { configuration.userContentController() };
    let handler = GarconKeyboardHandler::new(ctx, app.clone(), mtm);
    for handler_name in [
        WINDOW_MESSAGE_HANDLER,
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
}
fn handle_keyboard_message(ctx: &IosWindowState, app: &AppHandle, message: &WKScriptMessage) {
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
    let Some(window) = app.get_webview_window(&ctx.label) else {
        return;
    };
    let name = name.to_string();
    if name != KEYBOARD_MESSAGE_HANDLER || payload == "environment" {
        let loading = webview_is_loading(&window);
        let trusted = ctx.lock(app).is_ok_and(|mut host| {
            if let Some(update) = host.reconcile_load_state(loading) {
                update_steer_shortcut(ctx, app, update);
            }
            host.is_trusted_active_message(main_frame, &source, app.config().build.dev_url.as_ref())
        });
        if !trusted {
            return;
        }
        match name.as_str() {
            WINDOW_MESSAGE_HANDLER
                if main_frame && payload == "close" && supports_multiple_scenes() =>
            {
                close_window(ctx, app)
            }
            APPEARANCE_MESSAGE_HANDLER => {
                if let Some([r, g, b]) = crate::switcher::parse_background_color(&payload) {
                    let color = opaque_color(
                        f64::from(r) / 255.0,
                        f64::from(g) / 255.0,
                        f64::from(b) / 255.0,
                    );
                    apply_background(&ctx.view, &color);
                }
            }
            POINTER_POLICY_MESSAGE_HANDLER => update_pointer_policy(ctx, &payload),
            KEYBOARD_MESSAGE_HANDLER => publish_environment(ctx, app, None, true),
            _ => {}
        }
        return;
    }
    let loading = webview_is_loading(&window);
    let Ok(mut host) = ctx.lock(app) else {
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
        update_steer_shortcut(ctx, app, update);
    }
}

fn settled_software_height(ctx: &IosWindowState) -> Option<u32> {
    software_height(ctx, None)
}

fn software_height(ctx: &IosWindowState, notification: Option<&NSNotification>) -> Option<u32> {
    let parent = ctx.view.superview()?;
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

fn publish_environment(ctx: &IosWindowState, app: &AppHandle, height: Option<u32>, force: bool) {
    let hardware = AnyClass::get(c"GCKeyboard").is_some_and(|cls| {
        // SAFETY: The linked GameController framework exposes this nullable GCKeyboard class property.
        let keyboard: Option<Retained<AnyObject>> =
            unsafe { objc2::msg_send![cls, coalescedKeyboard] };
        keyboard.is_some()
    });
    let previous = ctx.keyboard_env.get();
    let software = height.unwrap_or(previous.1);
    let current = (hardware, software);
    ctx.keyboard_env.set(current);
    if ctx.remote_document.get()
        && (force || current != previous)
        && let Some(window) = app.get_webview_window(&ctx.label)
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
                UISceneDidActivateNotification,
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
                    for context in contexts() {
                        let ctx = &*context;
                        if &*name == UISceneDidActivateNotification {
                            defer_main(ctx, &app, |ctx, app| {
                                attach_scene(ctx, &app);
                                if ctx.remote_document.get() {
                                    snapshot(&app, &ctx.label);
                                } else if ctx.restore_pending.get()
                                    && let Some(window) = app.get_webview_window(&ctx.label)
                                    && webview_is_loading(&window) == Some(false)
                                    && current_webview_url(&ctx.view).is_some_and(|url| {
                                        crate::platform::is_local_launcher_url(
                                            &url,
                                            app.config().build.dev_url.as_ref(),
                                        )
                                    })
                                {
                                    restore(ctx, &app);
                                }
                            });
                            continue;
                        }
                        let showing = &*name == UIKeyboardWillShowNotification;
                        if showing
                            || &*name == UIKeyboardWillChangeFrameNotification
                            || &*name == UIKeyboardDidChangeFrameNotification
                            || &*name == GCKeyboardDidConnectNotification
                        {
                            refresh_assistant(ctx);
                        }
                        if showing || &*name == UIKeyboardWillChangeFrameNotification {
                            publish_environment(
                                ctx,
                                &app,
                                software_height(ctx, Some(notification)),
                                false,
                            );
                            if showing {
                                defer_main(ctx, &app, |ctx, _| refresh_assistant(ctx));
                            }
                        } else if &*name == UIKeyboardWillHideNotification
                            || &*name == UIKeyboardDidHideNotification
                        {
                            publish_environment(ctx, &app, Some(0), false);
                        } else if &*name == UIApplicationWillResignActiveNotification {
                            snapshot(&app, &ctx.label);
                            reset_input(ctx);
                            ctx.suppress_context_menu_until.set(None);
                        } else if &*name == UIKeyboardDidChangeFrameNotification
                            || &*name == UIApplicationDidBecomeActiveNotification
                        {
                            publish_environment(ctx, &app, settled_software_height(ctx), false);
                        } else {
                            publish_environment(ctx, &app, None, false);
                        }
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

fn install_key_command(ctx: &IosWindowState, controller: &UIViewController, mtm: MainThreadMarker) {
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
    *ctx.steer_command.borrow_mut() = Some(command);
}
unsafe extern "C-unwind" fn handle_steer_or_submit(
    receiver: &AnyObject,
    _selector: Sel,
    _sender: Option<&AnyObject>,
) {
    if let Some(context) = contexts()
        .into_iter()
        .find(|c| c.controller_ptr == receiver as *const AnyObject as usize)
    {
        let ctx = &*context;
        dispatch_steer_or_submit(ctx);
    }
}

fn dispatch_steer_or_submit(ctx: &IosWindowState) -> bool {
    if !ctx.steer_active.get() {
        return false;
    }
    let Some(app) = STEER_APP.get() else {
        return false;
    };
    let Some(window) = app.get_webview_window(&ctx.label) else {
        return false;
    };
    let current = current_webview_url(&ctx.view);
    let loading = webview_is_loading(&window);
    let Ok(mut host) = ctx.lock(app) else {
        return false;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    let can_dispatch = host.can_dispatch_steer_shortcut(current.as_ref());
    drop(host);
    if let Some(update) = reconcile_update {
        update_steer_shortcut(ctx, app, update);
    }
    can_dispatch && window.eval(STEER_EVENT).is_ok()
}

fn set_steer_shortcut_active(ctx: &IosWindowState, window: &WebviewWindow, active: bool) {
    if ctx.steer_active.get() == active {
        return;
    }
    let Some(command) = ctx.steer_command.borrow().clone() else {
        return;
    };
    debug_assert_eq!(window.label(), ctx.label);
    let controller = &ctx.controller;
    if active {
        controller.addKeyCommand(&command);
    } else {
        controller.removeKeyCommand(&command);
    }
    ctx.steer_active.set(active);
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
            if let Some(ctx) = lookup(&label).filter(|ctx| ctx.epoch == epoch) {
                task(&ctx, app);
            }
        });
    }));
}
pub(crate) fn handle_navigation(
    app: &AppHandle,
    label: &str,
    url: &Url,
    dev_url: Option<&Url>,
) -> bool {
    let Some(context) = lookup(label) else {
        return crate::platform::is_local_launcher_url(url, dev_url);
    };
    let ctx = &*context;
    let window = app.get_webview_window(&ctx.label);
    let current = if crate::platform::is_local_launcher_url(url, dev_url) {
        None
    } else {
        current_webview_url(&ctx.view)
    };
    let loading = window.as_ref().and_then(webview_is_loading);
    let Ok(mut host) = ctx.lock(app) else {
        return false;
    };
    let reconcile_update = host.reconcile_load_state(loading);
    let action = crate::platform::single_webview_navigation(
        host.active_deployment(),
        host.chooser_return_pending,
        host.attempt.is_some(),
        url,
        dev_url,
    );
    match action {
        SingleWebviewNavigation::Allow => {
            host.note_in_mount_navigation(current.as_ref(), url);
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(ctx, app, update);
            }
            true
        }
        SingleWebviewNavigation::Deny | SingleWebviewNavigation::Ready => {
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(ctx, app, update);
            }
            false
        }
        SingleWebviewNavigation::ReturnToChooser => {
            if !host.can_request_chooser() {
                return false;
            }
            drop(host);
            if supports_multiple_scenes() {
                defer_main(ctx, app, |ctx, app| request_chooser_scene(ctx, &app));
            } else {
                return_in_place(ctx, app);
            }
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
            navigate_to_active(ctx, app, capture, target);
            false
        }
        SingleWebviewNavigation::PromptExternal => {
            let Some(capture) = host.active_capture() else {
                return false;
            };
            drop(host);
            if let Some(update) = reconcile_update {
                update_steer_shortcut(ctx, app, update);
            }
            present_external_prompt(ctx, app, capture, url.clone());
            false
        }
    }
}

fn return_in_place(ctx: &IosWindowState, app: &AppHandle) {
    let Some(launcher) = launcher_url(app.config().build.dev_url.as_ref()) else {
        return;
    };
    let Ok(mut host) = ctx.lock(app) else { return };
    let Some(generation) = host.stage_chooser_return() else {
        return;
    };
    let Some(capture) = host.active_capture() else {
        return;
    };
    drop(host);
    navigate_to_launcher(ctx, app, capture, generation, launcher);
}

fn close_window(ctx: &IosWindowState, app: &AppHandle) {
    let Ok(mut host) = ctx.lock(app) else { return };
    if !host.can_request_chooser() {
        return;
    }
    let destroy = ctx.view.window().and_then(|w| w.windowScene()).is_some()
        && host.root.begin_ios_close(&ctx.label);
    drop(host);
    if destroy {
        ctx.remote_document.set(false);
        defer_main(ctx, app, |ctx, app| {
            notify_choosers(&app);
            destroy_scene(ctx, &app);
        });
    } else {
        return_in_place(ctx, app);
    }
}

pub(crate) fn is_application_scene(scene: &UIScene) -> bool {
    // SAFETY: UIKit exports the immutable application role for the process lifetime.
    &*scene.session().role() == unsafe { UIWindowSceneSessionRoleApplication }
}
fn connected_window_scenes(mtm: MainThreadMarker) -> impl Iterator<Item = Retained<UIWindowScene>> {
    let scenes = UIApplication::sharedApplication(mtm)
        .connectedScenes()
        .allObjects();
    (0..scenes.count())
        .filter_map(move |index| scenes.objectAtIndex(index).downcast::<UIWindowScene>().ok())
}

pub(crate) fn first_unowned_application_scene() -> Option<Retained<UIWindowScene>> {
    let mtm = MainThreadMarker::new()?;
    let windows = contexts();
    first_application_scene(
        connected_window_scenes(mtm),
        |scene| is_application_scene(scene),
        |scene| scene.windows().count(),
        |scene| {
            INTENDED_SCENES.with_borrow(|targets| {
                targets
                    .values()
                    .any(|target| std::ptr::eq(&**target, &**scene))
            }) || windows.iter().any(|ctx| {
                ctx.view
                    .window()
                    .and_then(|window| window.windowScene())
                    .is_some_and(|owned| std::ptr::eq(&*owned, &**scene))
            })
        },
    )
}

fn has_empty_non_application_window_scene(mtm: MainThreadMarker) -> bool {
    connected_window_scenes(mtm)
        .any(|scene| !is_application_scene(&scene) && scene.windows().count() == 0)
}

const OPEN_SERVER_ACTIVITY: &str = "com.garconcode.garcon.open-server";

pub(crate) fn take_chooser_opener(options: &UISceneConnectionOptions) -> Option<ChooserOrigin> {
    let activities = options.userActivities().allObjects();
    let kind = NSString::from_str(OPEN_SERVER_ACTIVITY);
    (0..activities.count()).find_map(|index| {
        let activity = activities.objectAtIndex(index);
        if activity.activityType() != kind {
            return None;
        }
        let key = NSString::from_str("token");
        let key_obj: &AnyObject = &key;
        let token = activity
            .userInfo()
            .and_then(|info| info.objectForKey(key_obj))
            .and_then(|val| val.downcast_ref::<NSString>().map(NSString::to_string))
            .and_then(|s| s.parse::<u64>().ok())?;
        PENDING_CHOOSER_OPENERS.with_borrow_mut(|pending| pending.take(token))
    })
}

fn request_chooser_scene(ctx: &IosWindowState, app: &AppHandle) {
    if !ctx.lock(app).is_ok_and(|host| host.can_request_chooser()) {
        return;
    }
    let mtm = ctx.view.mtm();
    if has_empty_non_application_window_scene(mtm) {
        return_in_place(ctx, app);
        return;
    }
    let Some(scene) = ctx.view.window().and_then(|w| w.windowScene()) else {
        return_in_place(ctx, app);
        return;
    };
    let originating_scene: &UIScene = &scene;
    let options = UISceneActivationRequestOptions::new(mtm);
    options.setRequestingScene(Some(originating_scene));
    let request = UISceneSessionActivationRequest::request();
    request.setOptions(Some(&options));
    let origin_id = scene_persistent_id(originating_scene);
    let token = PENDING_CHOOSER_OPENERS
        .with_borrow_mut(|pending| pending.insert(ctx.label.clone(), origin_id));
    let activity = NSUserActivity::initWithActivityType(
        NSUserActivity::alloc(),
        &NSString::from_str(OPEN_SERVER_ACTIVITY),
    );
    let key = NSString::from_str("token");
    let value = NSString::from_str(&token.to_string());
    let typed = NSDictionary::from_slices(&[&*key], &[&*value]);
    // SAFETY: NSDictionary generics share a representation and the activity copies the NSString entries.
    unsafe {
        let untyped: Retained<NSDictionary> = Retained::cast_unchecked(typed);
        activity.addUserInfoEntriesFromDictionary(&untyped);
    }
    request.setUserActivity(Some(&activity));
    let handle = app.clone();
    let error_handler = RcBlock::new(move |_: NonNull<objc2_foundation::NSError>| {
        let _ = handle.run_on_main_thread(move || {
            PENDING_CHOOSER_OPENERS.with_borrow_mut(|pending| pending.remove(token));
        });
    });
    UIApplication::sharedApplication(mtm)
        .activateSceneSessionForRequest_errorHandler(&request, Some(&error_handler));
}

fn launcher_url(dev_url: Option<&Url>) -> Option<Url> {
    if tauri::is_dev()
        && let Some(dev_url) = dev_url
    {
        return Some(dev_url.clone());
    }
    Url::parse("tauri://localhost/").ok()
}

pub(crate) fn handle_window_destroyed(app: &AppHandle, label: &str) {
    INTENDED_SCENES.with_borrow_mut(|scenes| scenes.remove(label));
    if let Some(window) = lookup(label).and_then(|ctx| ctx.view.window()) {
        window.setWindowScene(None);
    }
    WINDOWS.with_borrow_mut(|windows| windows.remove(label));
    if let Ok(mut host) = app.state::<Host>().lock() {
        if host.ios_windows.get(label).is_some_and(|w| w.closing) {
            let _ = host.forget_ios_scene(label);
        }
        host.unregister_ios_window(label);
    }
    notify_choosers(app);
}
pub(crate) fn handle_content_process_terminate(webview: &tauri::Webview) {
    let Some(context) = lookup(webview.label()) else {
        return;
    };
    let ctx = &*context;
    let app = webview.app_handle();
    let Some(window) = app.get_webview_window(&ctx.label) else {
        return;
    };
    let Some(outcome) =
        app.state::<Host>().lock().ok().and_then(|mut host| {
            host.handle_ios_content_process_terminate(&ctx.label, Instant::now())
        })
    else {
        return;
    };
    ctx.restore_pending.set(false);
    ctx.view.setHidden(false);
    reset_document(
        ctx,
        matches!(
            &outcome,
            crate::switcher::Termination::ReturnToLauncher { .. }
        ),
    );
    clear_input_assistant(&ctx.view, ctx.view.mtm());
    set_steer_shortcut_active(ctx, &window, false);
    let (generation, document_generation) = match outcome {
        crate::switcher::Termination::ReloadActive { capture, target } => {
            navigate_to_active(ctx, app, capture, target);
            return;
        }
        crate::switcher::Termination::ReturnToLauncher {
            generation,
            document_generation,
        } => (generation, document_generation),
    };
    let Some(launcher) = launcher_url(app.config().build.dev_url.as_ref()) else {
        return;
    };
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock(&app).is_ok_and(|host| {
            host.termination_recovery_is_current(generation, document_generation)
        });
        if !valid {
            return;
        }
        if let Some(window) = app.get_webview_window(&ctx.label) {
            let _ = window.navigate(launcher);
        }
    });
}

fn navigate_to_launcher(
    ctx: &IosWindowState,
    app: &AppHandle,
    capture: ActiveCapture,
    generation: u64,
    launcher: Url,
) {
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock(&app).is_ok_and(|host| {
            host.chooser_return_pending
                && host.generation == generation
                && host.document_generation == capture.document_generation
                && host.windows.contains_key(&capture.id)
        });
        if !valid {
            return;
        }
        let Some(window) = app.get_webview_window(&ctx.label) else {
            return;
        };
        set_steer_shortcut_active(ctx, &window, false);
        ctx.remote_document.set(false);
        reset_input(ctx);
        if window.navigate(launcher).is_ok() {
            arm_chooser_return_timeout(ctx, &app, generation, capture.document_generation);
        } else if let Some(desired) = ctx.lock(&app).ok().and_then(|mut host| {
            host.cancel_chooser_return(generation, capture.document_generation)
        }) {
            resume_remote_input(ctx, &window, desired);
        }
    });
}

fn resume_remote_input(ctx: &IosWindowState, window: &WebviewWindow, desired: bool) {
    ctx.remote_document.set(true);
    publish_environment(ctx, window.app_handle(), None, true);
    set_steer_shortcut_active(ctx, window, desired);
}

fn arm_chooser_return_timeout(
    ctx: &IosWindowState,
    app: &AppHandle,
    generation: u64,
    document_generation: u64,
) {
    schedule(ctx, app, Duration::from_secs(5), move |ctx, task_handle| {
        let desired = ctx
            .lock(&task_handle)
            .ok()
            .and_then(|mut host| host.cancel_chooser_return(generation, document_generation));
        if let Some(desired) = desired
            && let Some(window) = task_handle.get_webview_window(&ctx.label)
        {
            resume_remote_input(ctx, &window, desired);
        }
    });
}

pub(crate) fn handle_page_load(
    app: &AppHandle,
    window: &WebviewWindow,
    payload: &tauri::webview::PageLoadPayload,
    dev_url: Option<&Url>,
) {
    let Some(context) = lookup(window.label()) else {
        return;
    };
    let ctx = &*context;
    install_window_method(ctx);
    let local_launcher = crate::platform::is_local_launcher_url(payload.url(), dev_url);
    if payload.event() == tauri::webview::PageLoadEvent::Finished {
        if local_launcher {
            defer_main(ctx, app, |ctx, app| restore(ctx, &app));
        } else {
            publish_environment(ctx, app, None, true);
        }
        return;
    }
    set_steer_shortcut_active(ctx, window, false);
    reset_document(ctx, local_launcher);
    refresh_assistant(ctx);
    let Ok(mut host) = ctx.lock(app) else {
        return;
    };
    let Some(outcome) = host
        .root
        .commit_ios_page(&ctx.label, payload.url(), dev_url)
    else {
        return;
    };
    let remote = !local_launcher && host.is_trusted_active_message(true, payload.url(), dev_url);
    drop(host);
    ctx.remote_document.set(remote);
    if remote || !ctx.restore_pending.get() || outcome.return_to_launcher {
        ctx.view.setHidden(false);
    }
    if remote {
        ctx.restore_pending.set(false);
        persist(ctx, app, Some(payload.url()));
        publish_environment(ctx, app, None, true);
    }
    if outcome.return_to_launcher
        && let Some(launcher) = launcher_url(dev_url)
    {
        navigate_back_to_launcher(ctx, app, launcher);
    }
    if (outcome.refresh_launcher && !outcome.return_to_launcher) || local_launcher {
        emit_chooser_update(ctx, app);
    }
}

fn navigate_back_to_launcher(ctx: &IosWindowState, app: &AppHandle, launcher: Url) {
    defer_main(ctx, app, move |ctx, app| {
        if let Some(window) = app.get_webview_window(&ctx.label) {
            let _ = window.navigate(launcher);
        }
    });
}

fn emit_chooser_update(ctx: &IosWindowState, app: &AppHandle) {
    if let Some(window) = app.get_webview_window(&ctx.label) {
        let _ = window.eval(format!(
            "window.dispatchEvent(new Event('{}'));",
            crate::switcher::CHOOSER_UPDATE_EVENT
        ));
    }
}

pub(crate) fn arm_connection_timeout(app: &AppHandle, label: &str, id: u64, generation: u64) {
    if MainThreadMarker::new().is_none() {
        let label = label.to_owned();
        let handle = app.clone();
        let _ =
            app.run_on_main_thread(move || arm_connection_timeout(&handle, &label, id, generation));
        return;
    }
    let Some(context) = lookup(label) else { return };
    let ctx = &*context;
    schedule(
        ctx,
        app,
        Duration::from_secs(10),
        move |ctx, task_handle| {
            let timed_out = ctx
                .lock(&task_handle)
                .is_ok_and(|mut host| host.timeout_single_webview_attempt(id, generation));
            if timed_out {
                ctx.view.setHidden(false);
                if let Some(window) = task_handle.get_webview_window(&ctx.label) {
                    stop_loading(&window);
                }
                emit_chooser_update(ctx, &task_handle);
            }
        },
    );
}

fn navigate_to_active(ctx: &IosWindowState, app: &AppHandle, capture: ActiveCapture, target: Url) {
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock(&app).is_ok_and(|host| {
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
        let Some(window) = app.get_webview_window(&ctx.label) else {
            return;
        };
        set_steer_shortcut_active(ctx, &window, false);
        if window.navigate(target).is_ok() {
            let dispatched = ctx.lock(&app).is_ok_and(|mut host| {
                host.mark_reload_dispatched(capture.generation, capture.document_generation)
            });
            if dispatched {
                arm_reload_timeout(ctx, &app, capture.generation, capture.document_generation);
            }
        } else if !recover_failed_reload(
            ctx,
            &app,
            &window,
            capture.generation,
            capture.document_generation,
        ) {
            let desired = ctx.lock(&app).ok().and_then(|mut host| {
                host.cancel_reload(capture.generation, capture.document_generation)
            });
            if let Some(desired) = desired {
                set_steer_shortcut_active(ctx, &window, desired);
            }
        }
    });
}

fn recover_failed_reload(
    ctx: &IosWindowState,
    app: &AppHandle,
    window: &WebviewWindow,
    generation: u64,
    document_generation: u64,
) -> bool {
    if !ctx
        .lock(app)
        .is_ok_and(|mut host| host.fail_termination_reload(generation, document_generation))
    {
        return false;
    }
    ctx.restore_pending.set(false);
    ctx.view.setHidden(false);
    reset_document(ctx, true);
    stop_loading(window);
    if let Some(launcher) = launcher_url(app.config().build.dev_url.as_ref()) {
        let _ = window.navigate(launcher);
    }
    true
}

fn arm_reload_timeout(
    ctx: &IosWindowState,
    app: &AppHandle,
    generation: u64,
    document_generation: u64,
) {
    schedule(
        ctx,
        app,
        Duration::from_secs(10),
        move |ctx, task_handle| {
            let Some(window) = task_handle.get_webview_window(&ctx.label) else {
                return;
            };
            if recover_failed_reload(ctx, &task_handle, &window, generation, document_generation) {
                return;
            }
            let loading = webview_is_loading(&window);
            let Ok(mut host) = ctx.lock(&task_handle) else {
                return;
            };
            if let Some(update) = host.reconcile_load_state(loading) {
                drop(host);
                update_steer_shortcut(ctx, &task_handle, update);
                return;
            }
            let desired = host.cancel_reload(generation, document_generation);
            drop(host);
            if let Some(desired) = desired {
                stop_loading(&window);
                set_steer_shortcut_active(ctx, &window, desired);
            }
        },
    );
}

fn update_steer_shortcut(ctx: &IosWindowState, app: &AppHandle, update: ShortcutUpdate) {
    defer_main(ctx, app, move |ctx, app| {
        let current = ctx
            .lock(&app)
            .is_ok_and(|host| host.shortcut_update_is_current(update));
        if !current {
            return;
        }
        if let Some(window) = app.get_webview_window(&ctx.label) {
            set_steer_shortcut_active(ctx, &window, update.active);
        }
    });
}

fn external_target_is_current(
    ctx: &IosWindowState,
    app: &AppHandle,
    capture: ActiveCapture,
    target: &Url,
) -> bool {
    ctx.lock(app)
        .is_ok_and(|host| host.external_destination(capture, target).is_some())
}

fn present_external_prompt(
    ctx: &IosWindowState,
    app: &AppHandle,
    capture: ActiveCapture,
    target: Url,
) {
    if !external_target_is_current(ctx, app, capture, &target) {
        return;
    }
    defer_main(ctx, app, move |ctx, app| {
        if !external_target_is_current(ctx, &app, capture, &target) {
            return;
        }
        let Some(window) = app.get_webview_window(&ctx.label) else {
            return;
        };
        let handle = app.clone();
        let label = ctx.label.clone();
        let epoch = ctx.epoch;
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
                let Some(ctx) = lookup(&label).filter(|ctx| ctx.epoch == epoch) else {
                    return;
                };
                let admitted = ctx.lock(&open_handle).is_ok_and(|mut host| {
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

fn update_pointer_policy(ctx: &IosWindowState, payload: &str) {
    match serde_json::from_str(payload) {
        Ok(PointerPolicy::Rects { rects }) => {
            ctx.pointer_passthrough_rects.replace(rects.map(|rects| {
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
            ctx.suppress_context_menu_until
                .set(Some(Instant::now() + duration));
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
    let Some(context) = contexts()
        .into_iter()
        .find(|ctx| std::ptr::eq(&*ctx.view, this))
    else {
        return;
    };
    let ctx = &*context;
    if ctx
        .suppress_context_menu_until
        .get()
        .is_some_and(|until| Instant::now() <= until)
        && std::ptr::eq(
            &*builder.system(),
            &*UIMenuSystem::contextSystem(this.mtm()),
        )
    {
        ctx.suppress_context_menu_until.take();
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

fn install_window_method(ctx: &IosWindowState) {
    let Some(window) = ctx.view.window() else {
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
        && let Some(context) = contexts().into_iter().find(|ctx| {
            ctx.view
                .window()
                .is_some_and(|window| std::ptr::eq(&*window, this))
        })
    {
        let ctx = &*context;
        let view = &ctx.view;
        let consumed = match presses {
            Some(presses) => consume_return(ctx, this, presses),
            None => consume_secondary(ctx, this, view, event),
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

fn consume_return(ctx: &IosWindowState, window: &UIWindow, event: &UIPressesEvent) -> bool {
    let presses = event.allPresses().allObjects();
    let swallowed = ctx.swallowed_steer_press.get();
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
                ctx.swallowed_steer_press.set(0);
                !mixed
            }
            UIPressPhase::Changed | UIPressPhase::Began => !mixed,
            _ => false,
        };
    }
    ctx.swallowed_steer_press.set(0);
    if let Some(address) = candidate
        && !mixed
        && ctx.steer_active.get()
        && unobstructed(window)
        && dispatch_steer_or_submit(ctx)
    {
        ctx.swallowed_steer_press.set(address);
        return true;
    }
    false
}

fn consume_secondary(
    ctx: &IosWindowState,
    window: &UIWindow,
    view: &UIView,
    event: &UIEvent,
) -> bool {
    let swallowed = ctx.swallowed_secondary_touch.get();
    let Some(touches) = event.allTouches().filter(|touches| touches.count() != 0) else {
        ctx.swallowed_secondary_touch.set(0);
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
                    ctx.suppress_context_menu_until.set(None);
                }
            }
        }
        if let Some(phase) = matched_phase {
            if matches!(phase, UITouchPhase::Ended | UITouchPhase::Cancelled) {
                ctx.swallowed_secondary_touch.set(0);
                return all_other_stationary;
            }
            return touches.count() == 1;
        }
        ctx.swallowed_secondary_touch.set(0);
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
        && dispatch_secondary(ctx, window, view, event, &touch)
    {
        ctx.swallowed_secondary_touch
            .set(Retained::as_ptr(&touch) as usize);
        return true;
    }
    ctx.suppress_context_menu_until.set(None);
    false
}

fn dispatch_secondary(
    ctx: &IosWindowState,
    window: &UIWindow,
    view: &UIView,
    event: &UIEvent,
    touch: &UITouch,
) -> bool {
    let flags = event.modifierFlags();
    let control = flags.contains(UIKeyModifierFlags::Control);
    let alternate = flags.contains(UIKeyModifierFlags::Alternate);
    let command = flags.contains(UIKeyModifierFlags::Command);
    let secondary = event.buttonMask() == UIEventButtonMask::Secondary
        || (event.buttonMask() == UIEventButtonMask::Primary && control && !alternate && !command);
    if !secondary || !ctx.remote_document.get() || !unobstructed(window) {
        return false;
    }
    let Some(app) = STEER_APP.get() else {
        return false;
    };
    let Some(remote) = app.get_webview_window(&ctx.label) else {
        return false;
    };
    let Some(source) = current_webview_url(view) else {
        return false;
    };
    let scroll = scroll_view(view);
    if !(-0.01..=0.01).contains(&(scroll.zoomScale() - scroll.minimumZoomScale())) {
        return false;
    }
    if !ctx.lock(app).is_ok_and(|host| {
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
        || {
            ctx.pointer_passthrough_rects
                .borrow()
                .as_ref()
                .is_none_or(|rects| {
                    rects.iter().any(|&[left, top, w, h]| {
                        (left..left + w).contains(&x) && (top..top + h).contains(&y)
                    })
                })
        }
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
    fn lock<'a>(&'a self, app: &'a AppHandle) -> Result<WindowGuard<'a>, ()> {
        let root = app.state::<Host>().inner().lock().map_err(|_| ())?;
        if !root.ios_windows.contains_key(&self.label) {
            return Err(());
        }
        Ok(WindowGuard {
            root,
            label: &self.label,
        })
    }
}

fn lookup(label: &str) -> Option<Rc<IosWindowState>> {
    WINDOWS.with_borrow(|windows| windows.get(label).cloned())
}
fn contexts() -> Vec<Rc<IosWindowState>> {
    WINDOWS.with_borrow(|windows| windows.values().cloned().collect())
}
pub(crate) fn supports_multiple_scenes() -> bool {
    static MULTIPLE: OnceLock<bool> = OnceLock::new();
    MULTIPLE.get().copied().unwrap_or_else(|| {
        MainThreadMarker::new().is_some_and(|mtm| {
            *MULTIPLE.get_or_init(|| UIApplication::sharedApplication(mtm).supportsMultipleScenes())
        })
    })
}
fn scene_persistent_id(scene: &UIScene) -> String {
    scene.session().persistentIdentifier().to_string()
}
fn window_scene_id(view: &UIView) -> Option<String> {
    let scene = view.window()?.windowScene()?;
    is_application_scene(&scene).then(|| scene_persistent_id(&scene))
}
fn focus_window_scene(label: &str) -> bool {
    let Some(ctx) = lookup(label) else {
        return false;
    };
    let Some(scene) = ctx.view.window().and_then(|window| window.windowScene()) else {
        return false;
    };
    let request = UISceneSessionActivationRequest::requestWithSession(&scene.session());
    UIApplication::sharedApplication(ctx.view.mtm())
        .activateSceneSessionForRequest_errorHandler(&request, None);
    true
}
fn rollback_close(ctx: &IosWindowState, app: &AppHandle) {
    if let Ok(mut host) = ctx.lock(app) {
        ctx.remote_document
            .set(host.root.rollback_ios_close(&ctx.label));
    }
    notify_choosers(app);
}
fn destroy_scene(ctx: &IosWindowState, app: &AppHandle) {
    let Ok(mut host) = ctx.lock(app) else { return };
    if !host.closing {
        return;
    }
    if !host.root.can_dispatch_ios_close(&ctx.label) {
        let committed = host.can_request_chooser();
        drop(host);
        notify_choosers(app);
        if committed {
            ctx.remote_document.set(true);
            return_in_place(ctx, app);
        }
        return;
    }
    drop(host);
    let Some(scene) = ctx.view.window().and_then(|window| window.windowScene()) else {
        rollback_close(ctx, app);
        return;
    };
    let label = ctx.label.clone();
    let epoch = ctx.epoch;
    let handle = app.clone();
    let error_handler = RcBlock::new(move |_: NonNull<objc2_foundation::NSError>| {
        let label = label.clone();
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if let Some(current) = lookup(&label).filter(|current| current.epoch == epoch) {
                rollback_close(&current, &app);
            }
        });
    });
    UIApplication::sharedApplication(ctx.view.mtm())
        .requestSceneSessionDestruction_options_errorHandler(
            &scene.session(),
            None,
            Some(&error_handler),
        );
}
pub(crate) fn request_close_chooser_window(app: &AppHandle, label: &str) -> Result<(), String> {
    let label = label.to_owned();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let Some(ctx) = lookup(&label) else { return };
        let target = {
            let Ok(mut host) = ctx.lock(&handle) else {
                return;
            };
            if !host.chooser_open
                || host.active_deployment().is_some()
                || !host.root.begin_ios_close(&label)
            {
                return;
            }
            host.root.ios_focus_target(&label)
        };
        notify_choosers(&handle);
        if let Some(id) = target {
            focus_window_scene(&id);
        }
        destroy_scene(&ctx, &handle);
    })
    .map_err(|_| "Unable to close chooser.".to_string())
}
pub(crate) fn notify_choosers(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        for ctx in contexts() {
            if ctx
                .lock(&handle)
                .is_ok_and(|host| host.chooser_open && !host.closing)
            {
                emit_chooser_update(&ctx, &handle);
            }
        }
    });
}
fn attach_scene(ctx: &IosWindowState, app: &AppHandle) -> Option<String> {
    let window = ctx.view.window()?;
    let current = window.windowScene();
    let intended = INTENDED_SCENES.with_borrow(|scenes| scenes.get(&ctx.label).cloned());
    if let Some(target) = intended {
        if current
            .as_ref()
            .is_none_or(|scene| !std::ptr::eq(&**scene, &*target))
        {
            window.setWindowScene(Some(&target));
        }
        let actual = window.windowScene()?;
        if !std::ptr::eq(&*actual, &*target) {
            return None;
        }
        INTENDED_SCENES.with_borrow_mut(|scenes| scenes.remove(&ctx.label));
    } else if current.is_some_and(|scene| !is_application_scene(&scene)) {
        let app_scene = first_unowned_application_scene()?;
        window.setWindowScene(Some(&app_scene));
    }
    let id = window_scene_id(&ctx.view)?;
    let mut host = ctx.lock(app).ok()?;
    if host.scene_id.as_ref() != Some(&id) {
        let stale = host.root.set_ios_window_scene_id(&ctx.label, id.clone());
        drop(host);
        if let Some(stale) = stale {
            WINDOWS.with_borrow_mut(|windows| windows.remove(&stale));
        }
        defer_main(ctx, app, |_, app| notify_choosers(&app));
    }
    Some(id)
}
fn persist(ctx: &IosWindowState, app: &AppHandle, url: Option<&Url>) {
    attach_scene(ctx, app);
    if let Ok(mut host) = app.state::<Host>().lock() {
        host.persist_ios_scene_url(&ctx.label, url);
    }
}
pub(crate) fn snapshot(app: &AppHandle, label: &str) {
    if let Some(ctx) = lookup(label)
        && ctx.remote_document.get()
    {
        let loading = app
            .get_webview_window(label)
            .as_ref()
            .and_then(webview_is_loading);
        let url = current_webview_url(&ctx.view);
        attach_scene(&ctx, app);
        if let Ok(mut host) = app.state::<Host>().lock() {
            host.snapshot_ios_route(label, url.as_ref(), loading);
        }
    }
}
pub(crate) fn unhide(window: &WebviewWindow) {
    let label = window.label().to_owned();
    let _ = window.run_on_main_thread(move || {
        if let Some(ctx) = lookup(&label) {
            ctx.view.setHidden(false);
        }
    });
}
fn restore(ctx: &IosWindowState, app: &AppHandle) {
    let Some(id) = attach_scene(ctx, app) else {
        ctx.view.setHidden(true);
        return;
    };
    if !ctx.restore_pending.replace(false) {
        ctx.view.setHidden(false);
        return;
    }
    let Some(window) = app.get_webview_window(&ctx.label) else {
        ctx.view.setHidden(false);
        return;
    };
    let attempt = app.state::<Host>().lock().ok().and_then(|mut host| {
        host.begin_ios_restore(&ctx.label, &id, app.config().build.dev_url.as_ref())
    });
    if let Some((attempt, target, generation)) = attempt {
        if window.navigate(target).is_ok() {
            arm_connection_timeout(app, &ctx.label, attempt, generation);
            schedule(ctx, app, Duration::from_secs(1), |ctx, _| {
                ctx.view.setHidden(false)
            });
        } else {
            ctx.view.setHidden(false);
            if let Ok(mut host) = ctx.lock(app) {
                host.timeout_single_webview_attempt(attempt, generation);
            }
        }
        emit_chooser_update(ctx, app);
    } else {
        ctx.view.setHidden(false);
    }
}
