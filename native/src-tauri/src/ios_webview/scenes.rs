use super::*;
pub(super) fn close_window(ctx: &IosWindowState, app: &AppHandle) {
    let Ok(mut host) = ctx.lock() else { return };
    if !host.can_request_chooser() {
        return;
    }
    let destroy = ctx.window_scene().is_some() && host.root.begin_ios_close(&ctx.label);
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
            windows.iter().any(|ctx| {
                ctx.intended_scene
                    .borrow()
                    .as_ref()
                    .is_some_and(|target| std::ptr::eq(&**target, &**scene))
                    || ctx
                        .view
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

pub(crate) fn chooser_origin(options: &UISceneConnectionOptions) -> Option<String> {
    let activities = options.userActivities().allObjects();
    let kind = NSString::from_str(OPEN_SERVER_ACTIVITY);
    (0..activities.count()).find_map(|index| {
        let activity = activities.objectAtIndex(index);
        if activity.activityType() != kind {
            return None;
        }
        let key = NSString::from_str("originSceneId");
        let key_obj: &AnyObject = &key;
        activity
            .userInfo()?
            .objectForKey(key_obj)?
            .downcast_ref::<NSString>()
            .map(NSString::to_string)
    })
}

pub(super) fn request_chooser_scene(ctx: &IosWindowState, app: &AppHandle) {
    if !ctx.lock().is_ok_and(|host| host.can_request_chooser()) {
        return;
    }
    let mtm = ctx.view.mtm();
    if has_empty_non_application_window_scene(mtm) {
        return_in_place(ctx, app);
        return;
    }
    let Some(scene) = ctx.window_scene() else {
        return_in_place(ctx, app);
        return;
    };
    let originating_scene: &UIScene = &scene;
    let options = UISceneActivationRequestOptions::new(mtm);
    options.setRequestingScene(Some(originating_scene));
    let request = UISceneSessionActivationRequest::request();
    request.setOptions(Some(&options));
    let origin_id = scene_persistent_id(originating_scene);
    let activity = NSUserActivity::initWithActivityType(
        NSUserActivity::alloc(),
        &NSString::from_str(OPEN_SERVER_ACTIVITY),
    );
    let key = NSString::from_str("originSceneId");
    let value = NSString::from_str(&origin_id);
    let typed = NSDictionary::from_slices(&[&*key], &[&*value]);
    // SAFETY: NSDictionary generics share a representation and the activity copies the NSString entries.
    unsafe {
        let untyped: Retained<NSDictionary> = Retained::cast_unchecked(typed);
        activity.addUserInfoEntriesFromDictionary(&untyped);
    }
    request.setUserActivity(Some(&activity));
    UIApplication::sharedApplication(mtm)
        .activateSceneSessionForRequest_errorHandler(&request, None);
}

pub(crate) fn handle_window_destroyed(app: &AppHandle, label: &str) {
    if let Some(window) = EVICTED_WINDOWS
        .with_borrow_mut(|windows| windows.remove(label))
        .or_else(|| lookup(label).and_then(|ctx| ctx.view.window()))
    {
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
fn focus_window_scene(label: &str) {
    let Some(ctx) = lookup(label) else {
        return;
    };
    let Some(scene) = ctx.window_scene() else {
        return;
    };
    let request = UISceneSessionActivationRequest::requestWithSession(&scene.session());
    UIApplication::sharedApplication(ctx.view.mtm())
        .activateSceneSessionForRequest_errorHandler(&request, None);
}
fn rollback_close(ctx: &IosWindowState, app: &AppHandle) {
    if let Ok(mut host) = ctx.lock() {
        ctx.remote_document
            .set(host.root.rollback_ios_close(&ctx.label));
    }
    notify_choosers(app);
}
fn destroy_scene(ctx: &IosWindowState, app: &AppHandle) {
    let Ok(mut host) = ctx.lock() else { return };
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
    let Some(scene) = ctx.window_scene() else {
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
            if let Some(current) = lookup_current(&label, epoch) {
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
pub(crate) fn request_close_chooser_window(
    app: &AppHandle,
    label: &str,
    target: Option<String>,
) -> Result<(), String> {
    let label = label.to_owned();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let Some(ctx) = lookup(&label) else { return };
        notify_choosers(&handle);
        if let Some(id) = target {
            focus_window_scene(&id);
        }
        destroy_scene(&ctx, &handle);
    })
    .map_err(|_| "Unable to close chooser.".to_string())
}
pub(crate) fn notify_choosers(app: &AppHandle) {
    let _ = app.run_on_main_thread(move || {
        for ctx in contexts() {
            if ctx
                .lock()
                .is_ok_and(|host| host.chooser_open && !host.closing)
            {
                emit_chooser_update(&ctx);
            }
        }
    });
}
pub(super) fn attach_scene(ctx: &IosWindowState, app: &AppHandle) -> Option<String> {
    let window = ctx.view.window()?;
    let current = window.windowScene();
    let intended = ctx.intended_scene.borrow().clone();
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
        ctx.intended_scene.take();
    } else if current.is_some_and(|scene| !is_application_scene(&scene)) {
        let app_scene = first_unowned_application_scene()?;
        window.setWindowScene(Some(&app_scene));
    }
    let id = window_scene_id(&ctx.view)?;
    let mut host = ctx.lock().ok()?;
    if host.scene_id.as_ref() != Some(&id) {
        let stale = host.root.set_ios_window_scene_id(&ctx.label, id.clone());
        drop(host);
        if let Some(stale) = stale
            && let Some(old) = WINDOWS.with_borrow_mut(|windows| windows.remove(&stale))
            && let Some(window) = old.view.window()
        {
            EVICTED_WINDOWS.with_borrow_mut(|windows| windows.insert(stale, window));
        }
        defer_main(ctx, app, |_, app| notify_choosers(&app));
    }
    Some(id)
}
pub(super) fn persist(ctx: &IosWindowState, app: &AppHandle, url: Option<&Url>) {
    attach_scene(ctx, app);
    if let Ok(mut host) = app.state::<Host>().lock() {
        host.snapshot_ios_route(&ctx.label, url, None);
    }
}
pub(crate) fn snapshot(app: &AppHandle, label: &str) {
    if let Some(ctx) = lookup(label)
        && ctx.remote_document.get()
    {
        let loading = Some(is_loading(&ctx.view));
        let url = current_webview_url(&ctx.view);
        attach_scene(&ctx, app);
        if let Ok(mut host) = app.state::<Host>().lock() {
            host.snapshot_ios_route(label, url.as_ref(), loading);
        }
    }
}
pub(super) fn restore(ctx: &IosWindowState, app: &AppHandle) {
    let Some(id) = attach_scene(ctx, app) else {
        ctx.view.setHidden(true);
        return;
    };
    let attempt = ctx
        .window()
        .filter(|_| ctx.restore_pending.replace(false))
        .and_then(|window| {
            let mut host = ctx.lock().ok()?;
            let attempt = host
                .root
                .begin_ios_restore(&ctx.label, &id, ctx.dev_url())?;
            Some((window, attempt))
        });
    if let Some((window, (attempt, target, generation))) = attempt {
        if window.navigate(target).is_ok() {
            arm_connection_timeout(app, &ctx.label, attempt, generation);
            schedule(ctx, app, Duration::from_secs(1), |ctx, _| {
                ctx.view.setHidden(false)
            });
            emit_chooser_update(ctx);
            return;
        }
        if let Ok(mut host) = ctx.lock() {
            host.timeout_single_webview_attempt(attempt, generation);
        }
        emit_chooser_update(ctx);
    }
    ctx.view.setHidden(false);
}
