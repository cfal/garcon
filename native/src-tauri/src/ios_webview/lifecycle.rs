use super::*;
pub(crate) fn handle_navigation(app: &AppHandle, label: &str, url: &Url) -> bool {
    let dev_url = app.config().build.dev_url.as_ref();
    let Some(context) = lookup(label) else {
        return crate::platform::is_local_launcher_url(url, dev_url);
    };
    let ctx = &*context;

    let current = if crate::platform::is_local_launcher_url(url, dev_url) {
        None
    } else {
        current_webview_url(&ctx.view)
    };
    let Some(mut host) = lock_reconciled(ctx) else {
        return false;
    };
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
            true
        }
        SingleWebviewNavigation::Deny | SingleWebviewNavigation::Ready => {
            drop(host);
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
            present_external_prompt(ctx, app, capture, url.clone());
            false
        }
    }
}

pub(super) fn return_in_place(ctx: &IosWindowState, app: &AppHandle) {
    let launcher = launcher_url(ctx.dev_url());
    let Ok(mut host) = ctx.lock() else { return };
    if host.stage_chooser_return().is_none() {
        return;
    };
    let Some(capture) = host.active_capture() else {
        return;
    };
    drop(host);
    navigate_to_launcher(ctx, app, capture, launcher);
}

fn launcher_url(dev_url: Option<&Url>) -> Url {
    if tauri::is_dev()
        && let Some(dev_url) = dev_url
    {
        return dev_url.clone();
    }
    Url::parse("tauri://localhost/").expect("valid bundled launcher URL")
}

pub(crate) fn handle_content_process_terminate(webview: &tauri::Webview) {
    let Some(context) = lookup(webview.label()) else {
        return;
    };
    let ctx = &*context;
    let app = webview.app_handle();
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
    clear_input_assistant(&ctx.view);
    set_steer_shortcut_active(ctx, false);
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
    let launcher = launcher_url(ctx.dev_url());
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock().is_ok_and(|host| {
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
    launcher: Url,
) {
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock().is_ok_and(|host| {
            host.chooser_return_pending
                && host.generation == capture.generation
                && host.document_generation == capture.document_generation
                && host.windows.contains_key(&capture.id)
        });
        if !valid {
            return;
        }
        let Some(window) = app.get_webview_window(&ctx.label) else {
            return;
        };
        set_steer_shortcut_active(ctx, false);
        ctx.remote_document.set(false);
        reset_input(ctx);
        if window.navigate(launcher).is_ok() {
            arm_chooser_return_timeout(ctx, &app, capture);
        } else {
            abandon_chooser_return(ctx, capture);
        }
    });
}
fn abandon_chooser_return(ctx: &IosWindowState, capture: ActiveCapture) {
    let desired = ctx.lock().ok().and_then(|mut host| {
        host.cancel_chooser_return(capture.generation, capture.document_generation)
    });
    if let Some(desired) = desired {
        ctx.remote_document.set(true);
        publish_environment(ctx, None, true);
        set_steer_shortcut_active(ctx, desired);
    }
}
fn arm_chooser_return_timeout(ctx: &IosWindowState, app: &AppHandle, capture: ActiveCapture) {
    schedule(ctx, app, Duration::from_secs(5), move |ctx, _| {
        abandon_chooser_return(ctx, capture)
    });
}
pub(crate) fn handle_page_load(
    app: &AppHandle,
    window: &WebviewWindow,
    payload: &tauri::webview::PageLoadPayload,
) {
    let dev_url = app.config().build.dev_url.as_ref();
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
            publish_environment(ctx, None, true);
        }
        return;
    }
    set_steer_shortcut_active(ctx, false);
    reset_document(ctx, local_launcher);
    clear_input_assistant(&ctx.view);
    let Ok(mut host) = ctx.lock() else {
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
        publish_environment(ctx, None, true);
    }
    if outcome.return_to_launcher {
        navigate_back_to_launcher(ctx, app, launcher_url(dev_url));
    }
    if (outcome.refresh_launcher && !outcome.return_to_launcher) || local_launcher {
        emit_chooser_update(ctx);
    }
}

fn navigate_back_to_launcher(ctx: &IosWindowState, app: &AppHandle, launcher: Url) {
    defer_main(ctx, app, move |ctx, app| {
        if let Some(window) = app.get_webview_window(&ctx.label) {
            let _ = window.navigate(launcher);
        }
    });
}

pub(super) fn emit_chooser_update(ctx: &IosWindowState) {
    if let Some(window) = ctx.window() {
        crate::host::emit_chooser_update(&window);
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
                .lock()
                .is_ok_and(|mut host| host.timeout_single_webview_attempt(id, generation));
            if timed_out {
                reveal_and_stop(&task_handle, &ctx.label);
                emit_chooser_update(ctx);
            }
        },
    );
}

fn navigate_to_active(ctx: &IosWindowState, app: &AppHandle, capture: ActiveCapture, target: Url) {
    defer_main(ctx, app, move |ctx, app| {
        let valid = ctx.lock().is_ok_and(|host| {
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
        set_steer_shortcut_active(ctx, false);
        if window.navigate(target).is_ok() {
            let dispatched = ctx
                .lock()
                .is_ok_and(|mut host| host.mark_reload_dispatched(capture));
            if dispatched {
                arm_reload_timeout(ctx, &app, capture);
            }
        } else if !recover_failed_reload(ctx, &app, &window, capture) {
            let desired = ctx
                .lock()
                .ok()
                .and_then(|mut host| host.cancel_reload(capture));
            if let Some(desired) = desired {
                set_steer_shortcut_active(ctx, desired);
            }
        }
    });
}

fn recover_failed_reload(
    ctx: &IosWindowState,
    app: &AppHandle,
    window: &WebviewWindow,
    capture: ActiveCapture,
) -> bool {
    if !ctx
        .lock()
        .is_ok_and(|mut host| host.fail_termination_reload(capture))
    {
        return false;
    }
    ctx.restore_pending.set(false);
    ctx.view.setHidden(false);
    reset_document(ctx, true);
    stop_view_loading(&ctx.view);
    let _ = window.navigate(launcher_url(app.config().build.dev_url.as_ref()));
    true
}

fn arm_reload_timeout(ctx: &IosWindowState, app: &AppHandle, capture: ActiveCapture) {
    schedule(
        ctx,
        app,
        Duration::from_secs(10),
        move |ctx, task_handle| {
            let Some(window) = task_handle.get_webview_window(&ctx.label) else {
                return;
            };
            if recover_failed_reload(ctx, &task_handle, &window, capture) {
                return;
            }
            let Some(mut host) = lock_reconciled(ctx) else {
                return;
            };
            let desired = host.cancel_reload(capture);
            drop(host);
            if let Some(desired) = desired {
                stop_view_loading(&ctx.view);
                set_steer_shortcut_active(ctx, desired);
            }
        },
    );
}

pub(super) fn update_steer_shortcut(ctx: &IosWindowState, app: &AppHandle, update: ShortcutUpdate) {
    defer_main(ctx, app, move |ctx, _| {
        let current = ctx
            .lock()
            .is_ok_and(|host| host.shortcut_update_is_current(update));
        if current {
            set_steer_shortcut_active(ctx, update.active);
        }
    });
}

fn external_target_is_current(ctx: &IosWindowState, capture: ActiveCapture, target: &Url) -> bool {
    ctx.lock()
        .is_ok_and(|host| host.external_destination(capture, target).is_some())
}

fn present_external_prompt(
    ctx: &IosWindowState,
    app: &AppHandle,
    capture: ActiveCapture,
    target: Url,
) {
    if !external_target_is_current(ctx, capture, &target) {
        return;
    }
    defer_main(ctx, app, move |ctx, _| {
        if !external_target_is_current(ctx, capture, &target) {
            return;
        }
        let controller = &ctx.controller;
        let mtm = ctx.view.mtm();
        let label = ctx.label.clone();
        let epoch = ctx.epoch;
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

        let open_target = target.clone();
        let open_action = RcBlock::new(move |_action: NonNull<UIAlertAction>| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Some(ctx) = lookup_current(&label, epoch) else {
                return;
            };
            let admitted = ctx.lock().is_ok_and(|mut host| {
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
