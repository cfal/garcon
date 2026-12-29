use super::*;
pub(super) fn clear_input_assistant(webview: &UIView) {
    if !idiom_is_ipad(webview.mtm()) {
        return;
    }
    clear_input_assistant_item(&webview.inputAssistantItem());
}

fn clear_input_assistant_item(item: &UITextInputAssistantItem) {
    if !item.leadingBarButtonGroups().is_empty() {
        item.setLeadingBarButtonGroups(&NSArray::new());
    }
    if !item.trailingBarButtonGroups().is_empty() {
        item.setTrailingBarButtonGroups(&NSArray::new());
    }
}

thread_local! {
    static CLEARING_INPUT_ASSISTANT: Cell<bool> = const { Cell::new(false) };
}

struct AssistantClearGuard;

impl Drop for AssistantClearGuard {
    fn drop(&mut self) {
        CLEARING_INPUT_ASSISTANT.set(false);
    }
}

pub(super) fn install_input_assistant_method(view: &UIView) {
    if !idiom_is_ipad(view.mtm()) {
        return;
    }
    let class = view.class();
    if std::ptr::eq(class, UIView::class()) || INPUT_ASSISTANT_SUPERCLASS.get().is_some() {
        return;
    }
    let Some(parent) = class.superclass() else {
        return;
    };
    let _ = INPUT_ASSISTANT_SUPERCLASS.set(parent);
    // SAFETY: The main-thread WebView subclass inherits this public object getter with encoding @@:.
    unsafe {
        let implementation = std::mem::transmute::<
            unsafe extern "C-unwind" fn(&UIView, Sel) -> *mut UITextInputAssistantItem,
            Imp,
        >(input_assistant_item);
        class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            Sel::register(c"inputAssistantItem"),
            implementation,
            c"@@:".as_ptr(),
        );
    }
}

unsafe extern "C-unwind" fn input_assistant_item(
    this: &UIView,
    _: Sel,
) -> *mut UITextInputAssistantItem {
    let Some(&parent) = INPUT_ASSISTANT_SUPERCLASS.get() else {
        return std::ptr::null_mut();
    };
    // SAFETY: The registered superclass getter returns a borrowed assistant item on the main thread.
    let raw: *mut UITextInputAssistantItem =
        unsafe { objc2::msg_send![super(this, parent), inputAssistantItem] };
    if !CLEARING_INPUT_ASSISTANT.replace(true) {
        let _guard = AssistantClearGuard;
        // SAFETY: The getter result is live and retained only while its groups are updated.
        if let Some(item) = unsafe { Retained::<UITextInputAssistantItem>::retain(raw) } {
            clear_input_assistant_item(&item);
        }
    }
    raw
}

pub(super) fn reset_input(ctx: &IosWindowState) {
    ctx.swallowed_steer_press.set(0);
    ctx.swallowed_secondary_touch.set(0);
}

pub(super) fn reset_document(ctx: &IosWindowState, local: bool) {
    ctx.remote_document.set(false);
    reset_input(ctx);
    ctx.pointer_passthrough_rects.replace(None);
    ctx.suppress_context_menu_until.set(None);
    if local {
        install_launcher_background(&ctx.view);
    }
}

pub(crate) struct BridgeMessageHandlerIvars {
    label: String,
    epoch: u64,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BridgeMessageHandlerIvars]
    pub(crate) struct BridgeMessageHandler;

    unsafe impl NSObjectProtocol for BridgeMessageHandler {}

    unsafe impl WKScriptMessageHandler for BridgeMessageHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            if let Some(ctx) = lookup_current(&self.ivars().label, self.ivars().epoch) {
                handle_bridge_message(&ctx, message);
            }
        }
    }
);

impl BridgeMessageHandler {
    fn new(ctx: &IosWindowState, mtm: MainThreadMarker) -> Retained<Self> {
        let handler = mtm.alloc::<Self>().set_ivars(BridgeMessageHandlerIvars {
            label: ctx.label.clone(),
            epoch: ctx.epoch,
        });
        // SAFETY: The main-thread NSObject subclass is initialized through its superclass.
        unsafe { objc2::msg_send![super(handler), init] }
    }
}

fn user_content_controller(webview: &UIView) -> Retained<WKUserContentController> {
    // SAFETY: On the main thread, the receiver is a WKWebView returning its configuration.
    let configuration: Retained<WKWebViewConfiguration> =
        unsafe { objc2::msg_send![webview, configuration] };
    // SAFETY: The configuration returns its live user content controller on the main thread.
    unsafe { configuration.userContentController() }
}

pub(super) fn install_keyboard_message_handler(
    ctx: &IosWindowState,
    webview: &UIView,
    mtm: MainThreadMarker,
) {
    let controller = user_content_controller(webview);
    let handler = BridgeMessageHandler::new(ctx, mtm);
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
fn handle_bridge_message(ctx: &IosWindowState, message: &WKScriptMessage) {
    let app = &ctx.app;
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
    let Some(mut host) = lock_reconciled(ctx) else {
        return;
    };
    let name = name.to_string();
    if name != KEYBOARD_MESSAGE_HANDLER || payload == "environment" {
        let trusted = host.is_trusted_active_message(main_frame, &source, ctx.dev_url());
        drop(host);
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
            KEYBOARD_MESSAGE_HANDLER => publish_environment(ctx, None, true),
            _ => {}
        }
        return;
    }
    let outcome = host.keyboard_message(main_frame, &payload, &source, ctx.dev_url());
    drop(host);
    if let Some(update) = outcome.update {
        update_steer_shortcut(ctx, app, update);
    }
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

pub(super) fn hardware_keyboard_connected() -> bool {
    AnyClass::get(c"GCKeyboard").is_some_and(|cls| {
        // SAFETY: The linked GameController framework exposes this nullable GCKeyboard class property.
        let keyboard: Option<Retained<AnyObject>> =
            unsafe { objc2::msg_send![cls, coalescedKeyboard] };
        keyboard.is_some()
    })
}

fn refresh_bridge_script(ctx: &IosWindowState, hardware: bool) {
    use crate::platform::BridgeScriptPlan;

    let dev_url = ctx.dev_url();
    let can_close = supports_multiple_scenes();
    let expected = bridge_script_with_hardware(dev_url, can_close, hardware);
    let stale = bridge_script_with_hardware(dev_url, can_close, !hardware);
    let controller = user_content_controller(&ctx.view);
    // SAFETY: The live controller returns its user scripts on the main thread.
    let existing = unsafe { controller.userScripts() };
    let mut kept = Vec::with_capacity(existing.count());
    let mut sources = Vec::with_capacity(existing.count());
    for index in 0..existing.count() {
        let script = existing.objectAtIndex(index);
        // SAFETY: The retained user script exposes its source on the main thread.
        sources.push(unsafe { script.source() }.to_string());
        kept.push(script);
    }
    match crate::platform::plan_bridge_script_refresh(&sources, &expected, &stale) {
        BridgeScriptPlan::Current => {}
        BridgeScriptPlan::Missing => return,
        BridgeScriptPlan::Replace(index) => {
            // SAFETY: The main-thread allocation and source are live throughout initialization.
            kept[index] = unsafe {
                WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    WKUserScript::alloc(ctx.view.mtm()),
                    &NSString::from_str(&expected),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                )
            };
            // SAFETY: All scripts remain retained while the main-thread controller restores their order.
            unsafe {
                controller.removeAllUserScripts();
                for script in &kept {
                    controller.addUserScript(script);
                }
            }
        }
    }
    ctx.bridge_script_hardware.set(Some(hardware));
}

pub(super) fn publish_environment(ctx: &IosWindowState, height: Option<u32>, force: bool) {
    let hardware = hardware_keyboard_connected();
    if ctx.bridge_script_hardware.get() != Some(hardware) {
        refresh_bridge_script(ctx, hardware);
    }
    let previous = ctx.keyboard_env.get();
    let software = height.unwrap_or(previous.1);
    let current = (hardware, software);
    ctx.keyboard_env.set(current);
    if ctx.remote_document.get() && (force || current != previous) {
        let detail = serde_json::json!({"hardwareConnected": hardware, "softwareHeight": software});
        ctx.dispatch_dom_event("garcon-native-keyboard-env", detail);
    }
}

#[derive(Clone, Copy)]
enum ObserverKind {
    WillShowOrChangeFrame,
    DidChange,
    Hide,
    ActivateScene,
    Active,
    Resign,
    HardwareChange,
}
pub(super) fn install_keyboard_observers() {
    KEYBOARD_OBSERVERS.with(|observers| {
        if !observers.borrow().is_empty() {
            return;
        }
        let center = NSNotificationCenter::defaultCenter();
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: UIKit and GameController export immutable notification names for the application lifetime.
        let names = unsafe {
            [
                (
                    UIKeyboardWillShowNotification,
                    ObserverKind::WillShowOrChangeFrame,
                ),
                (
                    UIKeyboardWillChangeFrameNotification,
                    ObserverKind::WillShowOrChangeFrame,
                ),
                (
                    UIKeyboardDidChangeFrameNotification,
                    ObserverKind::DidChange,
                ),
                (UIKeyboardWillHideNotification, ObserverKind::Hide),
                (UIKeyboardDidHideNotification, ObserverKind::Hide),
                (UISceneDidActivateNotification, ObserverKind::ActivateScene),
                (
                    UIApplicationDidBecomeActiveNotification,
                    ObserverKind::Active,
                ),
                (
                    UIApplicationWillResignActiveNotification,
                    ObserverKind::Resign,
                ),
                (
                    GCKeyboardDidConnectNotification,
                    ObserverKind::HardwareChange,
                ),
                (
                    GCKeyboardDidDisconnectNotification,
                    ObserverKind::HardwareChange,
                ),
            ]
        };
        for (name, kind) in names {
            let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
                if MainThreadMarker::new().is_none() {
                    return;
                }
                // SAFETY: The main queue notification remains live for this callback.
                let notification = unsafe { notification.as_ref() };
                for context in contexts() {
                    let ctx = &*context;
                    let app = &ctx.app;
                    use ObserverKind::*;
                    match kind {
                        ActivateScene => defer_main(ctx, app, |ctx, app| {
                            if ctx.remote_document.get() {
                                snapshot(&app, &ctx.label);
                            } else if ctx.restore_pending.get()
                                && !is_loading(&ctx.view)
                                && current_webview_url(&ctx.view).is_some_and(|url| {
                                    crate::platform::is_local_launcher_url(&url, ctx.dev_url())
                                })
                            {
                                restore(ctx, &app);
                            } else {
                                attach_scene(ctx, &app);
                            }
                        }),
                        WillShowOrChangeFrame => {
                            clear_input_assistant(&ctx.view);
                            publish_environment(
                                ctx,
                                software_height(ctx, Some(notification)),
                                false,
                            );
                            defer_main(ctx, app, |ctx, _| clear_input_assistant(&ctx.view));
                        }
                        Hide => publish_environment(ctx, Some(0), false),
                        Resign => {
                            snapshot(app, &ctx.label);
                            reset_input(ctx);
                            ctx.suppress_context_menu_until.set(None);
                        }
                        DidChange | Active => {
                            if matches!(kind, DidChange) {
                                clear_input_assistant(&ctx.view);
                            }
                            publish_environment(ctx, software_height(ctx, None), false);
                        }
                        HardwareChange => {
                            publish_environment(ctx, None, false);
                        }
                    }
                }
            });
            // SAFETY: The named notifications use the main queue and a block capturing only the observer kind.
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

pub(super) fn install_key_command(
    ctx: &IosWindowState,
    controller: &UIViewController,
    mtm: MainThreadMarker,
) {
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
    if let Some(context) = contexts().into_iter().find(|c| {
        std::ptr::eq(
            Retained::as_ptr(&c.controller).cast::<AnyObject>(),
            receiver,
        )
    }) {
        let ctx = &*context;
        dispatch_steer_or_submit(ctx);
    }
}

fn dispatch_steer_or_submit(ctx: &IosWindowState) -> bool {
    if !ctx.steer_active.get() {
        return false;
    }
    let Some(window) = ctx.window() else {
        return false;
    };
    let current = current_webview_url(&ctx.view);
    let Some(host) = lock_reconciled(ctx) else {
        return false;
    };
    let can_dispatch = host.can_dispatch_steer_shortcut(current.as_ref());
    drop(host);
    can_dispatch && window.eval(STEER_EVENT).is_ok()
}

pub(super) fn set_steer_shortcut_active(ctx: &IosWindowState, active: bool) {
    if ctx.steer_active.get() == active {
        return;
    }
    let Some(command) = ctx.steer_command.borrow().clone() else {
        return;
    };
    let controller = &ctx.controller;
    if active {
        controller.addKeyCommand(&command);
    } else {
        controller.removeKeyCommand(&command);
    }
    ctx.steer_active.set(active);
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

pub(super) fn install_menu_method(view: &UIView) {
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

pub(super) fn install_window_method(ctx: &IosWindowState) {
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
        let consumed = match presses {
            Some(presses) => consume_return(ctx, this, presses),
            None => consume_secondary(ctx, this, event),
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

fn consume_secondary(ctx: &IosWindowState, window: &UIWindow, event: &UIEvent) -> bool {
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
        && dispatch_secondary(ctx, window, event, &touch)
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
    event: &UIEvent,
    touch: &UITouch,
) -> bool {
    let view = &ctx.view;
    let flags = event.modifierFlags();
    let control = flags.contains(UIKeyModifierFlags::Control);
    let alternate = flags.contains(UIKeyModifierFlags::Alternate);
    let command = flags.contains(UIKeyModifierFlags::Command);
    let secondary = event.buttonMask() == UIEventButtonMask::Secondary
        || (event.buttonMask() == UIEventButtonMask::Primary && control && !alternate && !command);
    if !secondary || !ctx.remote_document.get() || !unobstructed(window) {
        return false;
    }
    let Some(source) = current_webview_url(view) else {
        return false;
    };
    let scroll = scroll_view(view);
    if !(-0.01..=0.01).contains(&(scroll.zoomScale() - scroll.minimumZoomScale())) {
        return false;
    }
    if !lock_reconciled(ctx).is_some_and(|host| {
        !host.chooser_return_pending
            && host.reload_pending.is_none()
            && host.is_trusted_active_message(true, &source, ctx.dev_url())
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
    ctx.dispatch_dom_event("garcon-native-contextmenu", detail)
}
