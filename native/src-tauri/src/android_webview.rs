use crate::{
    external_links::{LaunchGate, destination},
    host::Host,
    platform::{self, SingleWebviewNavigation as Nav},
    switcher::{PendingReload, SingleWebviewCapture, Switcher},
};
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JObject, JString, JValue},
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use url::Url;

static APP: OnceLock<AppHandle> = OnceLock::new();
const LOCAL: &str = "http://tauri.localhost/";
const DENY: i32 = 0;
const LAUNCHER: i32 = 1;
const REMOTE: i32 = 2;
struct Activity {
    vm: JavaVM,
    object: GlobalRef,
    epoch: i64,
}

#[derive(Default)]
pub(crate) struct Session {
    activity: Option<Arc<Activity>>,
    epoch: i64,
    seq: i64,
    local_document: bool,
    missing_permission: bool,
    gate: LaunchGate,
}

pub(crate) fn install(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

fn dev() -> Option<&'static Url> {
    APP.get()?
        .config()
        .build
        .dev_url
        .as_ref()
        .filter(|_| tauri::is_dev())
}

fn launcher() -> String {
    dev().map_or(LOCAL, Url::as_str).to_owned()
}

pub(crate) fn bridge_script() -> String {
    let origin = dev().map(|u| u.origin().ascii_serialization());
    format!(
        "{}(false, true, {}, false, false, false);",
        include_str!("../bridge.js"),
        serde_json::to_string(&origin).unwrap_or_default()
    )
}

fn local(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && (url.origin().ascii_serialization() == "http://tauri.localhost"
            || dev().is_some_and(|d| d.origin() == url.origin()))
}

fn decision(h: &Switcher, url: &Url) -> i32 {
    if platform::is_reserved_launcher_origin(url, dev()) {
        return if local(url)
            && platform::is_local_launcher_url(url, dev())
            && h.can_allow_launcher_subresources()
        {
            LAUNCHER
        } else {
            DENY
        };
    }
    if !h.chooser_return_pending
        && h.attempt.as_ref().is_none_or(|a| a.failure.is_none())
        && h.active_deployment().is_some_and(|d| d.allows(url))
    {
        REMOTE
    } else {
        DENY
    }
}

pub(crate) fn allowed(app: &AppHandle, url: &Url) -> bool {
    app.state::<Host>()
        .lock()
        .is_ok_and(|h| h.android.activity.is_some() && decision(&h, url) != DENY)
}

enum Action {
    Load(String),
    Reload(String),
    Stop,
    Update,
    Prompt(String, i64, i64),
    Dialog(String, i64, i64, i64),
}

impl Activity {
    fn send(&self, action: Action) {
        let Ok(mut env) = self.vm.attach_current_thread() else {
            return;
        };
        let call = |env: &mut JNIEnv| -> jni::errors::Result<()> {
            let epoch = JValue::Long(self.epoch);
            let obj = self.object.as_obj();
            match action {
                Action::Load(url) => {
                    let s = env.new_string(url)?;
                    env.call_method(
                        obj,
                        "loadUrlOnUi",
                        "(JLjava/lang/String;)V",
                        &[epoch, (&s).into()],
                    )?;
                }
                Action::Reload(url) => {
                    let s = env.new_string(url)?;
                    env.call_method(
                        obj,
                        "reloadOnUi",
                        "(JLjava/lang/String;)V",
                        &[epoch, (&s).into()],
                    )?;
                }
                Action::Stop => {
                    env.call_method(obj, "stopLoadingOnUi", "(J)V", &[epoch])?;
                }
                Action::Update => {
                    env.call_method(obj, "emitChooserUpdateOnUi", "(J)V", &[epoch])?;
                }
                Action::Prompt(url, id, g) => {
                    let s = env.new_string(url)?;
                    env.call_method(
                        obj,
                        "requestLocalNetworkPermissionOnUi",
                        "(JLjava/lang/String;JJ)V",
                        &[epoch, (&s).into(), JValue::Long(id), JValue::Long(g)],
                    )?;
                }
                Action::Dialog(url, id, g, doc) => {
                    let s = env.new_string(url)?;
                    env.call_method(
                        obj,
                        "showExternalLinkDialogOnUi",
                        "(JLjava/lang/String;JJJ)V",
                        &[
                            epoch,
                            (&s).into(),
                            JValue::Long(id),
                            JValue::Long(g),
                            JValue::Long(doc),
                        ],
                    )?;
                }
            }
            Ok(())
        };
        if call(&mut env).is_err() {
            let _ = env.exception_clear();
        }
    }
}

fn with_host<T>(f: impl FnOnce(&mut Switcher) -> Option<T>) -> Option<T> {
    let host = APP.get()?.state::<Host>();
    let mut guard = host.lock().ok()?;
    f(&mut guard)
}

pub(crate) fn notify() {
    if let Some(a) = with_host(|h| h.android.activity.clone()) {
        a.send(Action::Update)
    }
}

pub(crate) fn cancel() {
    if let Some(a) = with_host(|h| h.android.activity.clone()) {
        a.send(Action::Stop);
        a.send(Action::Load(launcher()))
    }
}

pub(crate) fn connect(id: u64, retry: bool) {
    let Some((a, url, g)) = with_host(|h| {
        Some((
            h.android.activity.clone()?,
            h.attempt(id).ok()?.target.url.clone(),
            h.generation,
        ))
    }) else {
        return;
    };
    if retry || platform::should_prompt_local_network_permission(&url) {
        a.send(Action::Prompt(url.to_string(), id as i64, g as i64))
    } else {
        a.send(Action::Load(url.to_string()));
        timeout(a.epoch, g, false, false);
    }
}

fn fail(h: &mut Switcher, mut message: String, network_error: bool) {
    if network_error && h.android.missing_permission {
        message.push_str(
            " Allow local network access in Android settings or tap Retry to request permission.",
        );
    }
    if h.active_deployment().is_some() && h.attempt.is_none() {
        h.snapshot_android();
        let _ = h.consume_restore();
    }
    h.fail_single_webview_attempt(message);
}

fn timeout(epoch: i64, g: u64, chooser: bool, grace: bool) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(if chooser {
            5
        } else if grace {
            20
        } else {
            10
        }))
        .await;
        let Some((a, url)) = with_host(|h| {
            if h.android.epoch != epoch || h.generation != g {
                return None;
            }
            let a = h.android.activity.clone()?;
            let url = if chooser {
                if !h.chooser_return_pending {
                    return None;
                }
                h.chooser_return_pending = false;
                h.document_url.clone()?
            } else {
                if h.attempt.is_none() && h.reload_pending.is_none() {
                    return None;
                }
                if !grace
                    && h.provisional_url
                        .as_ref()
                        .is_some_and(|url| h.active_deployment().is_some_and(|d| d.allows(url)))
                {
                    timeout(epoch, g, false, true);
                    return None;
                }
                fail(h, "The server did not respond in time.".into(), true);
                Url::parse(&launcher()).ok()?
            };
            Some((a, url))
        }) else {
            return;
        };
        a.send(Action::Stop);
        a.send(Action::Load(url.to_string()));
    });
}

fn string(env: &mut JNIEnv, value: &JString) -> Option<String> {
    if value.is_null() {
        None
    } else {
        env.get_string(value).ok().map(Into::into)
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_garconcode_garcon_GarconAndroidBridge_attach(
    env: JNIEnv,
    _: JObject,
    activity: JObject,
    epoch: i64,
    missing: jni::sys::jboolean,
) -> jni::sys::jstring {
    catch_unwind(AssertUnwindSafe(|| {
        if activity.is_null() {
            return None;
        }
        let peer = Arc::new(Activity {
            vm: env.get_java_vm().ok()?,
            object: env.new_global_ref(activity).ok()?,
            epoch,
        });
        let old = with_host(|h| {
            if epoch <= h.android.epoch {
                return None;
            }
            h.snapshot_android();
            Some(std::mem::replace(
                &mut h.android,
                Session {
                    activity: Some(peer.clone()),
                    epoch,
                    local_document: true,
                    missing_permission: missing != 0,
                    ..Session::default()
                },
            ))
        })?;
        drop(old);
        Some(env.new_string(launcher()).ok()?.into_raw())
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
extern "system" fn Java_com_garconcode_garcon_GarconAndroidBridge_route(
    mut env: JNIEnv,
    _: JObject,
    epoch: i64,
    op: JString,
    url: JString,
    current: JString,
    x: i64,
    y: i64,
    z: i64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let op = string(&mut env, &op)?;
        let raw = string(&mut env, &url)?;
        let current = string(&mut env, &current).and_then(|s| Url::parse(&s).ok());
        let url = match Url::parse(&raw) {
            Ok(url) => url,
            Err(_) if op == "blocked" => Url::parse(LOCAL).ok()?,
            Err(_) => return None,
        };
        let mut action = None;
        let mut timer = None;
        let mut restore = None;
        let mut retired = None;
        let (peer, result) = with_host(|h| {
            if h.android.epoch != epoch {
                return None;
            }
            let a = h.android.activity.clone()?;
            let remote = decision(h, &url) == REMOTE;
            let active = h.attempt.is_none()
                && h.committed_url.is_some()
                && !h.chooser_return_pending
                && h.reload_pending.is_none();
            let committed = active && !h.navigation_pending;
            let code = match op.as_str() {
                "syncPermission" => {
                    h.android.missing_permission = x != 0;
                    1
                }
                "idle" if active && h.android.seq == x && remote => {
                    h.commit_document();
                    h.navigation_pending = false;
                    h.provisional_url = None;
                    h.document_url = Some(url);
                    1
                }
                "destroy" | "gone" => {
                    if op == "gone" {
                        h.clear_restore();
                        h.reset_single_webview_to_launcher();
                    }
                    retired = h.android.activity.take();
                    1
                }
                "main" => {
                    let d = decision(h, &url);
                    if d == LAUNCHER {
                        h.android.local_document = true;
                    }
                    d
                }
                "resource" => {
                    if platform::is_local_launcher_url(&url, dev()) {
                        DENY
                    } else if !platform::is_reserved_launcher_origin(&url, dev()) {
                        REMOTE
                    } else if h.android.local_document
                        && h.can_allow_launcher_subresources()
                        && (local(&url)
                            || (url.username().is_empty()
                                && url.password().is_none()
                                && url.origin().ascii_serialization() == "http://ipc.localhost"))
                    {
                        LAUNCHER
                    } else {
                        DENY
                    }
                }
                "back" => i32::from(committed && remote),
                "appearance" => i32::from(
                    committed && remote && current.is_some_and(|c| c.origin() == url.origin()),
                ),
                "permission" => {
                    if h.generation != y as u64 || h.attempt_mut(x as u64)?.target.url != url {
                        return None;
                    }
                    h.android.missing_permission = z != 0;
                    action = Some(Action::Load(raw));
                    timer = Some((h.generation, false));
                    1
                }
                "navigate" => {
                    if x == 0 {
                        return Some((
                            a,
                            i32::from(
                                matches!(url.scheme(), "http" | "https")
                                    && !platform::is_reserved_launcher_origin(&url, dev()),
                            ),
                        ));
                    }
                    let nav = if y != 0 {
                        platform::single_webview_navigation_for_request(
                            h.active_deployment(),
                            h.chooser_return_pending,
                            h.attempt.is_some(),
                            &url,
                            dev(),
                            true,
                        )
                    } else {
                        platform::single_webview_navigation(
                            h.active_deployment(),
                            h.chooser_return_pending,
                            h.attempt.is_some(),
                            &url,
                            dev(),
                        )
                    };
                    match nav {
                        Nav::Allow => {
                            if y != 0 && (h.attempt.is_some() || h.reload_pending.is_some()) {
                                h.provisional_url = Some(url.clone());
                            }
                            i32::from(decision(h, &url) != DENY)
                        }
                        Nav::ReturnToChooser if active => {
                            h.provisional_url = None;
                            h.navigation_pending = false;
                            h.chooser_return_pending = true;
                            h.generation += 1;
                            action = Some(Action::Load(launcher()));
                            timer = Some((h.generation, true));
                            0
                        }
                        Nav::Reload if active => {
                            h.provisional_url = None;
                            h.navigation_pending = false;
                            let target = current
                                .filter(|u| decision(h, u) == REMOTE)
                                .or_else(|| h.document_url.clone())?;
                            h.generation += 1;
                            let capture = SingleWebviewCapture {
                                id: *h.windows.keys().next_back()?,
                                generation: h.generation,
                                document_generation: h.document_generation,
                            };
                            h.reload_pending =
                                Some(PendingReload::android(capture, target.clone()));
                            action = Some(Action::Reload(target.to_string()));
                            timer = Some((h.generation, false));
                            0
                        }
                        Nav::PromptExternal if committed && z != 0 && y == 0 => {
                            let target = destination(
                                h.active_deployment()?,
                                current.as_ref()?.as_str(),
                                &raw,
                            )?;
                            action = Some(Action::Dialog(
                                target.to_string(),
                                *h.windows.keys().next_back()? as i64,
                                h.generation as i64,
                                h.document_generation as i64,
                            ));
                            0
                        }
                        _ => {
                            if y != 0 && (h.attempt.is_some() || h.reload_pending.is_some()) {
                                let stay_on_launcher =
                                    h.android.local_document && !h.navigation_pending;
                                fail(h, "Server redirected outside its mount.".into(), false);
                                action = Some(if stay_on_launcher {
                                    Action::Update
                                } else {
                                    Action::Load(launcher())
                                });
                            }
                            0
                        }
                    }
                }
                "confirm" => i32::from(
                    committed
                        && h.windows.contains_key(&(x as u64))
                        && h.generation == y as u64
                        && h.document_generation == z as u64
                        && !platform::is_reserved_launcher_origin(&url, dev())
                        && destination(
                            h.active_deployment()?,
                            h.document_url.as_ref()?.as_str(),
                            &raw,
                        )
                        .is_some()
                        && h.android.gate.admit(Instant::now()),
                ),
                "started" => {
                    if x <= h.android.seq {
                        return None;
                    }
                    h.android.seq = x;
                    match decision(h, &url) {
                        LAUNCHER => {
                            h.android.local_document = true;
                            if h.chooser_return_pending {
                                h.reset_single_webview_to_launcher();
                            }
                        }
                        REMOTE => h.android.local_document = false,
                        _ => {}
                    }
                    h.provisional_url = Some(url);
                    h.navigation_pending = true;
                    1
                }
                "history" => {
                    if committed && remote {
                        h.document_url = Some(url);
                    }
                    1
                }
                "commit" => {
                    if h.android.seq != x
                        || !h.navigation_pending
                        || h.provisional_url.as_ref() != Some(&url)
                    {
                        return None;
                    }
                    let kind = decision(h, &url);
                    if kind == REMOTE {
                        if let Some(id) = h.attempt.as_ref().map(|a| a.id) {
                            h.complete_attempt(id).ok()?;
                        } else {
                            h.commit_document();
                        }
                        h.reload_pending = None;
                        h.android.local_document = false;
                        h.committed_url = Some(url.clone());
                        let live = current.filter(|u| decision(h, u) == REMOTE).unwrap_or(url);
                        h.document_url = Some(live);
                    } else if kind == LAUNCHER {
                        if h.chooser_return_pending {
                            h.reset_single_webview_to_launcher();
                        }
                        restore = h.consume_restore();
                    }
                    h.navigation_pending = false;
                    h.provisional_url = None;
                    kind
                }
                "error" | "http" | "ssl" | "blocked" => {
                    if op == "ssl" {
                        let matches_target = |target: &Url| {
                            target[..url::Position::AfterQuery] == url[..url::Position::AfterQuery]
                        };
                        if !remote
                            || !(h
                                .attempt
                                .as_ref()
                                .is_some_and(|a| matches_target(&a.target.url))
                                || h.reload_pending
                                    .as_ref()
                                    .is_some_and(|r| r.matches_android_target(h, &url))
                                || ((h.navigation_pending
                                    || h.attempt.is_some()
                                    || h.reload_pending.is_some())
                                    && h.provisional_url.as_ref().is_some_and(matches_target)))
                        {
                            return None;
                        }
                    } else if op != "error" && h.attempt.is_none() && h.reload_pending.is_none() {
                        return None;
                    }
                    if matches!(op.as_str(), "error" | "http") && !remote {
                        return None;
                    }
                    if h.attempt.as_ref().is_some_and(|a| a.failure.is_some()) {
                        return None;
                    }
                    fail(
                        h,
                        if op == "http" {
                            format!("The server returned HTTP {x}.")
                        } else {
                            "Unable to load the server.".into()
                        },
                        op == "error",
                    );
                    1
                }
                _ => return None,
            };
            Some((a, code))
        })?;
        drop(retired);
        if let Some(action) = action {
            peer.send(action);
        }
        if let Some((g, chooser)) = timer {
            timeout(epoch, g, chooser, false);
        }
        if let Some(id) = restore {
            connect(id, false);
            peer.send(Action::Update);
        }
        Some(result)
    }))
    .ok()
    .flatten()
    .unwrap_or(DENY)
}
