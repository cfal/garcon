use std::rc::Rc;
use std::time::Duration;

use garcon_contract::browser::{
    BrowserActor, BrowserHolder, BrowserInputEvent, BrowserInputRequest, BrowserKeyAction,
    BrowserMouseAction, BrowserMouseButton, BrowserOpenRequest, BrowserTab, BrowserWatchRequest,
};
use garcon_interface::browser::ExecutionBrowserService;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::LocalSet;

use super::{
    Fixture, current_tab, eventually, html, isolated_fixture, open_as, reply, serve, start_fixture,
    target, testing,
};
use crate::browser::{BrowserRuntime, BrowserRuntimeOptions};

const ALT: u8 = 1;

const RECORDER: &str = "<script>
window.log = [];
const owner = (event) => {
  const node = event.composedPath()[0];
  return node.closest ? node.closest('select') || node : node;
};
for (const type of ['mousedown', 'keydown']) {
  document.addEventListener(type, (event) => {
    const select = owner(event);
    log.push(`${type}:${select.id}:${getComputedStyle(select).appearance}:${document.getAnimations().length}`);
  });
}
for (const type of ['mouseup', 'keyup']) document.addEventListener(type, () => log.push(type));
for (const type of ['input', 'change']) {
  document.addEventListener(type, (event) => log.push(`${type}:${event.target.id}:${event.isTrusted}:${event.target.value}`));
}
for (const select of document.querySelectorAll('select')) {
  for (const type of ['focus', 'blur']) select.addEventListener(type, () => log.push(`${type}:${select.id}`));
}
</script>";

fn selects_page() -> String {
    format!(
        r#"<!doctype html><html><head><title>Selects</title><style>
body {{ margin: 0; background: rgb(32, 48, 64); }}
select {{ position: fixed; left: 40px; width: 160px; height: 32px; }}
option[value="beta"] {{ background: rgb(0, 200, 0); }}
#dark option {{ color: white; }}
#oklchDark, #oklchDark option {{ color: oklch(100% 0 0); }}
#whiteBlack option {{ color: black; }}
#grayText, #grayText option {{ color: #aaa; }}
#focusBackground {{ background: white; color: black; }}
#focusBackground:focus {{ background: black; color: white; }}
#focusOpaque {{ background: transparent; color: black; }}
#focusOpaque:focus {{ background: black; color: white; }}
#focusTransparent {{ background: black; color: white; }}
#focusTransparent option {{ color: white; }}
#focusTransparent:focus {{ background: transparent; color: black; }}
#nearlyOpaque {{ background: rgb(0 0 0 / 0.999) linear-gradient(white, white); color: black; }}
#oklchOpaque {{ background: oklch(0 0 0); }}
#oklchOpaque, #oklchOpaque option {{ color: white; }}
#customized, #customized::picker(select) {{ appearance: base-select; }}
#importantPicker {{ background: black; color: white; }}
select#importantPicker::picker(select) {{ background: white !important; color: black; }}
</style></head><body>
<select id="choice" style="top: 40px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="many" multiple size="1" style="top: 120px"><option>One</option><option>Two</option></select>
<select id="list" size="3" style="top: 200px; height: 64px"><option>One</option><option>Two</option><option>Three</option></select>
<select id="forced" style="top: 300px; appearance: none !important"><option>One</option><option>Two</option></select>
<fieldset id="group" style="border: 0; margin: 0; padding: 0"><select id="grouped" style="top: 380px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select></fieldset>
<select id="lazy" style="top: 440px" onfocus="if (this.options.length === 1) this.add(new Option('Beta', 'beta'))"><option value="alpha">Alpha</option></select>
<select id="editor" style="top: 500px" data-editing="true" onblur="this.dataset.editing = 'false'"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="saver" style="top: 560px" onchange="this.blur()" onblur="this.dataset.saved = this.value"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="advance" style="top: 620px" onchange="document.getElementById('next').focus()"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<input id="next" style="position: fixed; left: 300px; top: 620px">
<select id="refocus" style="top: 40px; left: 240px" onclick="this.focus()"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="mutator" style="top: 200px; left: 240px" onfocus="document.append(document.createComment('render'))" onkeydown="document.append(document.createComment('render'))"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="lifecycle" style="top: 260px; left: 240px" onfocus="dispatchEvent(new PageTransitionEvent('pagehide'))"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="loadingEmpty" style="top: 320px; left: 240px" onfocus="loadLater(this)"></select>
<select id="loadingPlaceholder" style="top: 380px; left: 240px" onfocus="loadLater(this)"><option value="" disabled selected>Loading</option></select>
<select id="replacing" style="top: 440px; left: 240px" onfocus="replaceLater(this)"><option value="">Loading...</option></select>
<select id="baseControl" style="top: 500px; left: 240px; appearance: base-select"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="dark" style="top: 40px; left: 1000px; color: white; background: black"><option value="first">First</option><option value="second">Second</option></select>
<select id="darkControl" style="top: 40px; left: 600px; color: #fff; background: #000"><option value="first">First</option><option value="second">Second</option></select>
<select id="importantPicker" style="top: 560px; left: 600px"><option value="first">First</option><option value="second">Second</option></select>
<select id="oklchDark" style="top: 180px; left: 1000px; background: black"><option value="first">First</option><option value="second">Second</option></select>
<select id="indented" style="top: 320px; left: 1000px; text-indent: -9999px"><option value="first">First</option><option value="second">Second</option></select>
<div id="nest"></div>
<select id="whiteBlack" style="top: 600px; left: 1000px; background: white"><option value="first">First</option><option value="second">Second</option></select>
<select id="grayText" style="top: 460px; left: 1000px; background: black"><option value="first">First</option><option value="second">Second</option></select>
<select id="focusOpaque" style="top: 40px; left: 800px"><option value="first">First</option><option value="second">Second</option></select>
<select id="focusTransparent" style="top: 180px; left: 800px"><option value="first">First</option><option value="second">Second</option></select>
<select id="focusBackground" style="top: 740px; left: 1000px"><option value="first">First</option><option value="second">Second</option></select>
<select id="mutable" style="top: 560px; left: 240px"><option value="alpha">Alpha</option><option value="beta">Beta</option><option value="gamma">Gamma</option></select>
<input id="redirector" style="position: fixed; left: 400px; top: 40px; width: 120px; height: 24px" onblur="document.getElementById('redirected').focus()">
<input id="redirected" style="position: fixed; left: 400px; top: 80px; width: 120px; height: 24px">
<select id="redirectTarget" style="top: 120px; left: 400px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="nearlyOpaque" style="top: 440px; left: 400px"><option value="first">First</option><option value="second">Second</option></select>
<select id="oklchOpaque" style="top: 540px; left: 400px"><option value="first">First</option><option value="second">Second</option></select>
<select id="customized" style="top: 260px; left: 600px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="sizeOne" size="1" style="top: 480px; left: 800px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="sizeZeroOne" size="01" style="top: 560px; left: 800px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="sizeZero" size="0" style="top: 640px; left: 800px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<select id="cards" style="top: 120px; left: 600px"><option value="alpha">Alpha</option><option value="beta">Beta</option><option value="card">B Card</option></select>
<select id="stopper" style="top: 280px; left: 400px" onmousedown="event.stopPropagation()" onfocus="if (this.options.length === 1) this.add(new Option('Beta', 'beta'))"><option value="alpha">Alpha</option></select>
<select id="reentrant" style="top: 120px; left: 240px" onmousedown="synthesize()" onfocus="synthesize()"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>
<script>
function loadLater(select) {{
  if (select.dataset.loaded || select.dataset.manual) return;
  select.dataset.loaded = 'true';
  setTimeout(() => {{
    select.add(new Option('Alpha', 'alpha'));
    select.add(new Option('Beta', 'beta'));
  }}, 100);
}}
function replaceLater(select) {{
  if (select.dataset.loaded) return;
  select.dataset.loaded = 'true';
  setTimeout(() => select.replaceChildren(new Option('Alpha', 'alpha'), new Option('Beta', 'beta')), 300);
}}
function synthesize() {{
  const next = document.getElementById('next');
  next.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, key: ' ' }}));
  next.dispatchEvent(new MouseEvent('mousedown', {{ bubbles: true }}));
}}
</script>
<div id="host"></div>
<div id="redirecting"></div>
<select id="placeholder" required style="top: 740px"><option value="" disabled selected>Choose</option><option value="beta">Beta</option><option value="gamma">Gamma</option></select>
<script>
(() => {{
  const shadow = document.getElementById('host').attachShadow({{ mode: 'open' }});
  shadow.innerHTML = '<style>select {{ position: fixed; left: 40px; top: 680px; width: 160px; height: 32px; }} option[value="beta"] {{ background: rgb(0, 200, 0); }}</style><select id="shadowRefocus" style="left: 600px" onclick="this.focus()"><option value="alpha">Alpha</option><option value="beta">Beta</option></select><select id="shadowed" data-editing="true" onblur="this.dataset.editing = \'false\'"><option value="alpha">Alpha</option><option value="beta">Beta</option></select><input id="shadowInput" style="position: fixed; left: 240px; top: 680px; width: 120px; height: 24px"><select id="shadowLoading" style="left: 400px" onfocus="loadLater(this)"><option value="" disabled selected>Loading</option></select><select id="shadowReplacing" style="left: 400px; top: 740px" onfocus="replaceLater(this)"><option value="">Loading...</option></select>';
  const redirecting = document.getElementById('redirecting').attachShadow({{ mode: 'open' }});
  redirecting.innerHTML = '<style>input, select {{ position: fixed; left: 800px; width: 160px; height: 32px; }} option[value="beta"] {{ background: rgb(0, 200, 0); }}</style><input id="first" style="top: 320px"><input id="second" style="top: 360px"><select id="guarded" style="top: 400px"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>';
  redirecting.addEventListener('blur', (event) => {{
    if (event.target.id !== 'first') return;
    event.stopImmediatePropagation();
    redirecting.getElementById('second').focus();
  }}, true);
  const outer = document.getElementById('nest').attachShadow({{ mode: 'open' }});
  outer.innerHTML = '<input id="outerInput" style="position: fixed; left: 600px; top: 340px; width: 120px; height: 24px"><div id="component"></div>';
  outer.getElementById('component').attachShadow({{ mode: 'open' }}).innerHTML = '<style>select {{ position: fixed; left: 600px; top: 380px; width: 160px; height: 32px; }} option[value="beta"] {{ background: rgb(0, 200, 0); }}</style><select id="nested"><option value="alpha">Alpha</option><option value="beta">Beta</option></select>';
}})();
</script>
{RECORDER}</body></html>"#
    )
}

fn probe(id: &str) -> String {
    probe_in("document", id)
}

fn probe_in(root: &str, id: &str) -> String {
    format!(
        "(() => {{
  const root = {root};
  const select = root.getElementById('{id}');
  const option = select.options[1];
  const box = option ? option.getBoundingClientRect() : {{ x: 0, y: 0, width: 0, height: 0 }};
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  const own = select.getBoundingClientRect();
  const center = {{ x: own.x + own.width / 2, y: own.y + own.height / 2 }};
  return {{
    open: select.matches(':open'),
    appearance: getComputedStyle(select).appearance,
    animations: root.getAnimations().length,
    width: own.width,
    height: own.height,
    visible: box.width > 0 && box.height > 0 && root.elementFromPoint(x, y) === option,
    x, y,
    center,
    box: {{ x: box.x, y: box.y, width: box.width, height: box.height }},
    value: select.value,
    editing: select.dataset.editing ?? null,
    enabled: [...select.options].filter((option) => !option.disabled).length,
    saved: select.dataset.saved ?? null,
    focused: document.activeElement?.id ?? null,
    log,
  }};
}})()"
    )
}

async fn inspect_session(fixture: &Fixture, session: &str, expression: &str) -> Value {
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    let reply = connection
        .call(
            Some(session),
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true}),
        )
        .await
        .expect("evaluate");
    reply["result"]["value"].clone()
}

fn main_session(fixture: &Fixture, tab: &BrowserTab) -> String {
    fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)
        .expect("tab")
        .session_id
        .clone()
}

async fn inspect(fixture: &Fixture, tab: &BrowserTab, expression: &str) -> Value {
    inspect_session(fixture, &main_session(fixture, tab), expression).await
}

async fn send(fixture: &Fixture, tab: &BrowserTab, event: BrowserInputEvent) {
    fixture
        .runtime
        .input(BrowserInputRequest {
            target: target(tab),
            event,
        })
        .await
        .expect("user input");
}

async fn click(fixture: &Fixture, tab: &BrowserTab, x: f64, y: f64) {
    for (action, button, buttons, click_count) in [
        (BrowserMouseAction::Move, BrowserMouseButton::None, 0, 0),
        (BrowserMouseAction::Down, BrowserMouseButton::Left, 1, 1),
        (BrowserMouseAction::Up, BrowserMouseButton::Left, 0, 1),
    ] {
        let event = BrowserInputEvent::Mouse {
            action,
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers: 0,
        };
        send(fixture, tab, event).await;
    }
}

async fn press(fixture: &Fixture, tab: &BrowserTab, key: &str, code: &str, modifiers: u8) {
    for action in [BrowserKeyAction::Down, BrowserKeyAction::Up] {
        let event = BrowserInputEvent::Key {
            action,
            key: key.into(),
            code: code.into(),
            modifiers,
            repeat: false,
        };
        send(fixture, tab, event).await;
    }
}

fn count(state: &Value, entry: &str) -> usize {
    state["log"]
        .as_array()
        .map_or(0, |log| log.iter().filter(|item| *item == entry).count())
}

fn last_activation(state: &Value, kind: &str) -> String {
    state["log"]
        .as_array()
        .and_then(|log| {
            log.iter()
                .rev()
                .filter_map(Value::as_str)
                .find(|item| item.starts_with(kind))
        })
        .unwrap_or_default()
        .to_owned()
}

async fn settle<F: Fn(&Value) -> bool>(
    fixture: &Fixture,
    tab: &BrowserTab,
    id: &str,
    condition: F,
) -> Value {
    settle_expression(fixture, tab, &probe(id), condition).await
}

async fn settle_expression<F: Fn(&Value) -> bool>(
    fixture: &Fixture,
    tab: &BrowserTab,
    expression: &str,
    condition: F,
) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        let state = inspect(fixture, tab, expression).await;
        if condition(&state) {
            return state;
        }
        last = state;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the page did not settle within 10 s; last state: {last}");
}

fn restored(state: &Value, baseline: &Value) -> bool {
    state["open"] == false
        && state["animations"] == 0
        && state["appearance"] == baseline["appearance"]
        && state["width"] == baseline["width"]
        && state["height"] == baseline["height"]
}

async fn open_selects(fixture: &Fixture) -> BrowserTab {
    let origin = serve(Rc::new(|_: &str| html(&selects_page()))).await;
    let tab = open_as(fixture, BrowserActor::User, &format!("{origin}/")).await;
    eventually(async || {
        current_tab(&fixture.runtime, &tab.tab_id)
            .await
            .filter(|current| current.title == "Selects" && !current.loading)
    })
    .await;
    tab
}

#[tokio::test(flavor = "current_thread")]
async fn a_user_selects_an_option_from_the_in_document_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;
            assert_eq!(baseline["appearance"], "auto");
            assert_eq!(baseline["animations"], 0);

            click(&fixture, &tab, 120.0, 56.0).await;
            let opened = settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            assert_eq!(
                last_activation(&opened, "mousedown:"),
                "mousedown:choice:auto:0"
            );
            assert_eq!(count(&opened, "focus:choice"), 1);
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            assert!(y > 72.0, "Beta renders below the control: {opened}");

            click(&fixture, &tab, x, y).await;
            let selected = settle(&fixture, &tab, "choice", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            assert_eq!(count(&selected, "input:choice:true:beta"), 1);
            assert_eq!(count(&selected, "change:choice:true:beta"), 1);
            let log: Vec<&str> = selected["log"]
                .as_array()
                .expect("log")
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| item.starts_with("input:") || item.starts_with("change:"))
                .collect();
            assert_eq!(log, ["input:choice:true:beta", "change:choice:true:beta"]);

            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| state["visible"] == true).await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "choice", |state| restored(state, &baseline)).await;

            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| state["visible"] == true).await;
            click(&fixture, &tab, 700.0, 500.0).await;
            let dismissed =
                settle(&fixture, &tab, "choice", |state| restored(state, &baseline)).await;
            assert_eq!(dismissed["value"], "beta");

            inspect(
                &fixture,
                &tab,
                "document.getElementById('choice').addEventListener('mousedown', (event) => event.preventDefault())",
            )
            .await;
            let presses = count(&dismissed, "mouseup");
            click(&fixture, &tab, 120.0, 56.0).await;
            let cancelled = settle(&fixture, &tab, "choice", |state| {
                count(state, "mouseup") > presses && restored(state, &baseline)
            })
            .await;
            assert_eq!(
                last_activation(&cancelled, "mousedown:"),
                "mousedown:choice:auto:0"
            );
            let style = inspect(
                &fixture,
                &tab,
                "[document.getElementById('choice').getAttribute('style'), document.getElementById('choice').className, document.adoptedStyleSheets.length, document.styleSheets.length]",
            )
            .await;
            assert_eq!(style, json!(["top: 40px", "", 0, 1]));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn list_boxes_multiple_selects_and_important_appearance_keep_native_rendering() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            for (id, x, y) in [("many", 120.0, 136.0), ("list", 120.0, 220.0)] {
                click(&fixture, &tab, x, y).await;
                let state = settle(&fixture, &tab, id, |state| {
                    !last_activation(state, &format!("mousedown:{id}:")).is_empty()
                        && count(state, "mouseup") > 0
                })
                .await;
                let activation = last_activation(&state, &format!("mousedown:{id}:"));
                assert!(!activation.contains("base-select"), "{activation}");
                assert!(activation.ends_with(":0"), "{activation}");
                assert_eq!(state["animations"], 0);
                inspect(&fixture, &tab, "log.length = 0").await;
            }
            inspect(&fixture, &tab, "document.getElementById('many').focus()").await;
            press(&fixture, &tab, " ", "Space", 0).await;
            let keyed = settle(&fixture, &tab, "many", |state| {
                !last_activation(state, "keydown:many:").is_empty() && count(state, "keyup") > 0
            })
            .await;
            assert_eq!(
                last_activation(&keyed, "keydown:many:"),
                "keydown:many:auto:0"
            );
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let state = inspect(&fixture, &tab, &probe("many")).await;
                assert!(
                    state["animations"] == 0 && state["appearance"] == "auto",
                    "{state}"
                );
            }
            inspect(&fixture, &tab, "log.length = 0").await;
            in_garcon_world(&fixture, &tab, COUNT_CREATED_ANIMATIONS).await;
            inspect(&fixture, &tab, "document.getElementById('list').focus()").await;
            press(&fixture, &tab, " ", "Space", 0).await;
            let keyed = settle(&fixture, &tab, "list", |state| {
                !last_activation(state, "keydown:list:").is_empty() && count(state, "keyup") > 0
            })
            .await;
            assert_eq!(
                last_activation(&keyed, "keydown:list:"),
                "keydown:list:auto:0"
            );
            assert_eq!(
                in_garcon_world(&fixture, &tab, "globalThis.createdAnimations").await,
                json!(0),
                "effects were created for a list box"
            );
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let state = inspect(&fixture, &tab, &probe("list")).await;
                assert!(
                    state["animations"] == 0 && state["appearance"] == "auto",
                    "{state}"
                );
            }
            inspect(&fixture, &tab, "log.length = 0").await;

            click(&fixture, &tab, 120.0, 316.0).await;
            let forced = settle(&fixture, &tab, "forced", |state| state["open"] == true).await;
            assert_eq!(
                last_activation(&forced, "mousedown:forced:"),
                "mousedown:forced:none:0"
            );
            assert_eq!(forced["appearance"], "none");
            assert_eq!(forced["animations"], 0);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn keyboard_opens_navigates_and_dismisses_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(&fixture, &tab, "document.getElementById('choice').focus()").await;
            let baseline = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;

            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            let selected = settle(&fixture, &tab, "choice", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            assert_eq!(count(&selected, "input:choice:true:beta"), 1);
            assert_eq!(count(&selected, "change:choice:true:beta"), 1);

            let mut openers = vec![
                ("ArrowDown", "ArrowDown", ALT),
                ("F4", "F4", 0),
                (" ", "Space", ALT),
            ];
            if cfg!(not(target_os = "macos")) {
                openers.push(("Enter", "Enter", 0));
                openers.push(("Enter", "Enter", ALT));
            }
            for (key, code, modifiers) in openers {
                let opened =
                    settle(&fixture, &tab, "choice", |state| restored(state, &baseline)).await;
                let releases = count(&opened, "keyup");
                press(&fixture, &tab, key, code, modifiers).await;
                settle(&fixture, &tab, "choice", |state| {
                    count(state, "keyup") > releases && state["visible"] == true
                })
                .await;
                press(&fixture, &tab, "Escape", "Escape", 0).await;
                let dismissed =
                    settle(&fixture, &tab, "choice", |state| restored(state, &baseline)).await;
                assert_eq!(dismissed["value"], "beta", "{key}");
            }

            if cfg!(not(target_os = "macos")) {
                press(&fixture, &tab, "ArrowUp", "ArrowUp", 0).await;
                let state =
                    settle(&fixture, &tab, "choice", |state| state["value"] == "alpha").await;
                assert_eq!(state["open"], false);
                assert_eq!(last_activation(&state, "keydown:"), "keydown:choice:auto:0");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_cross_site_frame_paints_its_picker_into_the_parent_viewport() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let child = serve(Rc::new(|_: &str| html(&selects_page())))
                .await
                .replace("127.0.0.1", "localhost");
            let parent = serve(Rc::new(move |_: &str| {
                html(&format!(
                    "<title>Parent</title><style>body {{ margin: 0 }} iframe {{ position: fixed; left: 50px; top: 60px; width: 400px; height: 360px; border: 0 }}</style><iframe src=\"{child}/\"></iframe>"
                ))
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{parent}/")).await;
            let expression = probe("choice");
            let (session, baseline) = eventually(async || {
                let sessions: Vec<String> = fixture
                    .runtime
                    .tabs()
                    .into_iter()
                    .find(|candidate| candidate.id == tab.tab_id)?
                    .document
                    .borrow()
                    .isolated_sessions
                    .iter()
                    .filter(|(_, frame)| frame.ready)
                    .map(|(session, _)| session.clone())
                    .collect();
                let session = sessions.into_iter().next()?;
                let state = inspect_session(&fixture, &session, &expression).await;
                (state["open"] == false).then_some((session, state))
            })
            .await;

            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 170.0, 116.0).await;
            let opened = eventually(async || {
                let state = inspect_session(&fixture, &session, &expression).await;
                (state["open"] == true && state["visible"] == true).then_some(state)
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x") + 50.0,
                opened["y"].as_f64().expect("y") + 60.0,
            );
            click(&fixture, &tab, x, y).await;
            let selected = eventually(async || {
                let state = inspect_session(&fixture, &session, &expression).await;
                (state["value"] == "beta" && restored(&state, &baseline)).then_some(state)
            })
            .await;
            assert_eq!(count(&selected, "change:choice:true:beta"), 1);
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_adopted_popup_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|path: &str| match path {
                "/selects" => html(&selects_page()),
                _ => html(
                    "<title>Opener</title><button style=\"position: fixed; left: 0; top: 0; width: 200px; height: 100px\" onclick=\"window.open('/selects')\">Open</button>",
                ),
            }))
            .await;
            let opener = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &opener.tab_id)
                    .await
                    .filter(|current| current.title == "Opener" && !current.loading)
            })
            .await;
            click(&fixture, &opener, 100.0, 50.0).await;
            let popup = eventually(async || {
                fixture
                    .runtime
                    .list(None)
                    .await
                    .expect("list")
                    .tabs
                    .into_iter()
                    .find(|tab| tab.tab_id != opener.tab_id && tab.title == "Selects" && !tab.loading)
            })
            .await;
            assert_eq!(popup.holder, BrowserHolder::User);
            let baseline = settle(&fixture, &popup, "choice", |state| state["open"] == false).await;
            watch_frames(&fixture, &popup).await;
            painted(&fixture, &popup, |run| run == 0).await;
            click(&fixture, &popup, 120.0, 56.0).await;
            let opened = settle(&fixture, &popup, "choice", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            painted(&fixture, &popup, |run| run >= PAINTED_ROW).await;
            assert_eq!(
                last_activation(&opened, "mousedown:"),
                "mousedown:choice:auto:0"
            );
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &popup, x, y).await;
            let selected = settle(&fixture, &popup, "choice", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            assert_eq!(count(&selected, "change:choice:true:beta"), 1);
            painted(&fixture, &popup, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn focus_populated_options_appear_and_the_open_picker_takes_focus() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            click(&fixture, &tab, 120.0, 456.0).await;
            let opened = settle(&fixture, &tab, "lazy", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            assert_eq!(count(&opened, "focus:lazy"), 1);
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            let selected = settle(&fixture, &tab, "lazy", |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            assert_eq!(count(&selected, "change:lazy:true:beta"), 1);

            click(&fixture, &tab, 120.0, 516.0).await;
            let opened = settle(&fixture, &tab, "editor", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            assert_eq!(opened["editing"], "false");
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            let dismissed = settle(&fixture, &tab, "editor", |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;
            assert_eq!(dismissed["value"], "alpha");
            assert_eq!(dismissed["focused"], "editor");
            fixture.runtime.shutdown();
        })
        .await;
}

async fn choose_visible_beta(
    fixture: &Fixture,
    tab: &BrowserTab,
    id: &str,
    x: f64,
    y: f64,
) -> Value {
    painted(fixture, tab, |run| run == 0).await;
    click(fixture, tab, x, y).await;
    let opened = settle(fixture, tab, id, |state| {
        state["open"] == true && state["visible"] == true
    })
    .await;
    painted(fixture, tab, |run| run >= PAINTED_ROW).await;
    let (x, y) = (
        opened["x"].as_f64().expect("x"),
        opened["y"].as_f64().expect("y"),
    );
    click(fixture, tab, x, y).await;
    let selected = settle(fixture, tab, id, |state| {
        state["value"] == "beta" && state["open"] == false && state["animations"] == 0
    })
    .await;
    painted(fixture, tab, |run| run == 0).await;
    selected
}

#[tokio::test(flavor = "current_thread")]
async fn a_select_whose_focus_is_redirected_by_the_previous_field_paints_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            watch_frames(&fixture, &tab).await;
            inspect(
                &fixture,
                &tab,
                "document.getElementById('redirector').focus()",
            )
            .await;
            choose_visible_beta(&fixture, &tab, "redirectTarget", 480.0, 136.0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn selects_whose_mousedown_propagation_stops_paint_the_picker_through_focus() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            watch_frames(&fixture, &tab).await;
            choose_visible_beta(&fixture, &tab, "stopper", 480.0, 296.0).await;
            inspect(
                &fixture,
                &tab,
                "document.addEventListener('mousedown', (event) => { if (event.target.id === 'lazy') event.stopPropagation(); }, true)",
            )
            .await;
            choose_visible_beta(&fixture, &tab, "lazy", 120.0, 456.0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn press_space_escape_arrow_down(fixture: &Fixture, tab: &BrowserTab) -> Value {
    inspect(fixture, tab, "document.getElementById('choice').focus()").await;
    let baseline = settle(fixture, tab, "choice", |state| state["open"] == false).await;
    press(fixture, tab, " ", "Space", 0).await;
    press(fixture, tab, "Escape", "Escape", 0).await;
    press(fixture, tab, "ArrowDown", "ArrowDown", 0).await;
    baseline
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "current_thread")]
async fn consecutive_keys_reach_the_restored_closed_control() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = press_space_escape_arrow_down(&fixture, &tab).await;
            let state = settle(&fixture, &tab, "choice", |state| {
                count(state, "keyup") == 3 && restored(state, &baseline)
            })
            .await;
            assert_eq!(state["value"], "beta");
            assert_eq!(count(&state, "change:choice:true:beta"), 1);
            fixture.runtime.shutdown();
        })
        .await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "current_thread")]
async fn consecutive_keys_reopen_the_picker_with_a_plain_arrow_key() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = press_space_escape_arrow_down(&fixture, &tab).await;
            let state = settle(&fixture, &tab, "choice", |state| {
                count(state, "keyup") == 3
                    && state["open"] == true
                    && state["visible"] == true
                    && state["animations"] == 2
            })
            .await;
            assert_eq!(state["value"], "alpha");
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "choice", |state| restored(state, &baseline)).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_or_hiding_an_open_control_releases_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;
            let cases = [
                (
                    "choice",
                    56.0,
                    "document.getElementById('choice').disabled = true",
                    "document.getElementById('choice').disabled = false",
                ),
                (
                    "grouped",
                    396.0,
                    "document.getElementById('group').disabled = true",
                    "document.getElementById('group').disabled = false",
                ),
                (
                    "choice",
                    56.0,
                    "document.getElementById('choice').style.display = 'none'",
                    "document.getElementById('choice').style.display = ''",
                ),
                (
                    "choice",
                    56.0,
                    "document.getElementById('choice').style.visibility = 'hidden'",
                    "document.getElementById('choice').style.visibility = ''",
                ),
                (
                    "choice",
                    56.0,
                    "document.getElementById('choice').style.contentVisibility = 'hidden'",
                    "document.getElementById('choice').style.contentVisibility = ''",
                ),
                (
                    "choice",
                    56.0,
                    "document.body.inert = true",
                    "document.body.inert = false",
                ),
                (
                    "choice",
                    56.0,
                    "(() => { document.body.tabIndex = -1; document.body.focus(); return true; })()",
                    "(() => { document.body.removeAttribute('tabindex'); document.activeElement.blur(); return true; })()",
                ),
                (
                    "choice",
                    56.0,
                    "(() => { document.documentElement.tabIndex = -1; document.documentElement.focus(); return true; })()",
                    "(() => { document.documentElement.removeAttribute('tabindex'); document.activeElement.blur(); return true; })()",
                ),
                (
                    "choice",
                    56.0,
                    "document.getElementById('next').focus()",
                    "document.getElementById('next').blur()",
                ),
            ];
            for (id, y, invalidate, restore) in cases {
                click(&fixture, &tab, 120.0, y).await;
                settle(&fixture, &tab, id, |state| state["visible"] == true).await;
                inspect(&fixture, &tab, invalidate).await;
                let released = settle(&fixture, &tab, id, |state| {
                    state["animations"] == 0 && (state["open"] == false || state["width"] == 0)
                })
                .await;
                assert_eq!(released["appearance"], "auto", "{invalidate}");
                inspect(&fixture, &tab, restore).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let state = inspect(&fixture, &tab, &probe(id)).await;
                assert!(restored(&state, &baseline), "{restore}: {state}");
                assert_eq!(state["visible"], false, "{restore}");
                click(&fixture, &tab, 700.0, 500.0).await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

fn rewrite(document: &str, title: &str) -> String {
    let markup =
        selects_page().replace("<title>Selects</title>", &format!("<title>{title}</title>"));
    format!(
        "(() => {{ const target = {document}; target.open(); target.write({}); target.close(); return true; }})()",
        serde_json::to_string(&markup).expect("markup")
    )
}

#[tokio::test(flavor = "current_thread")]
async fn rewritten_documents_restore_the_activation_listeners() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(&fixture, &tab, &rewrite("document", "Rewritten")).await;
            settle_expression(&fixture, &tab, "document.title", |title| title == "Rewritten").await;
            let main = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|candidate| candidate.id == tab.tab_id)
                .expect("tab")
                .target_id
                .clone();
            assert_eq!(activation_capture_listeners(&fixture, &tab, &main).await, [1, 1]);
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            let opened = settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle(&fixture, &tab, "choice", |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;

            inspect(
                &fixture,
                &tab,
                "(() => { document.body.insertAdjacentHTML('beforeend', '<iframe id=\"written\" style=\"position: fixed; left: 300px; top: 60px; width: 400px; height: 360px; border: 0\"></iframe>'); return true; })()",
            )
            .await;
            inspect(&fixture, &tab, &rewrite("document.getElementById('written').contentDocument", "Frame")).await;
            let framed = format!(
                "document.getElementById('written').contentWindow.eval({})",
                serde_json::to_string(&probe("choice")).expect("probe")
            );
            let written = child_frame(&fixture, &tab, 0).await;
            assert_eq!(activation_capture_listeners(&fixture, &tab, &written).await, [1, 1]);
            let baseline =
                settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            click(&fixture, &tab, 420.0, 116.0).await;
            let opened = settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x") + 300.0,
                opened["y"].as_f64().expect("y") + 60.0,
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn choose_beta(fixture: &Fixture, tab: &BrowserTab, id: &str, y: f64, keyboard: bool) {
    if keyboard {
        inspect(
            fixture,
            tab,
            &format!("document.getElementById('{id}').focus()"),
        )
        .await;
        press(fixture, tab, " ", "Space", 0).await;
    } else {
        click(fixture, tab, 120.0, y).await;
    }
    let opened = settle(fixture, tab, id, |state| {
        state["open"] == true && state["visible"] == true
    })
    .await;
    if keyboard {
        press(fixture, tab, "ArrowDown", "ArrowDown", 0).await;
        press(fixture, tab, "Enter", "Enter", 0).await;
    } else {
        let (x, y) = (
            opened["x"].as_f64().expect("x"),
            opened["y"].as_f64().expect("y"),
        );
        click(fixture, tab, x, y).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn change_handlers_run_with_customizable_select_focus() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            for keyboard in [false, true] {
                inspect(
                    &fixture,
                    &tab,
                    "(() => { for (const id of ['saver', 'advance']) { const select = document.getElementById(id); select.value = 'alpha'; delete select.dataset.saved; } document.activeElement.blur(); return true; })()",
                )
                .await;
                choose_beta(&fixture, &tab, "saver", 576.0, keyboard).await;
                let saved = settle(&fixture, &tab, "saver", |state| {
                    state["value"] == "beta" && state["open"] == false && state["animations"] == 0
                })
                .await;
                assert_eq!(saved["saved"], "alpha", "keyboard {keyboard}");
                assert_eq!(saved["focused"], "saver", "keyboard {keyboard}");

                choose_beta(&fixture, &tab, "advance", 636.0, keyboard).await;
                let advanced = settle(&fixture, &tab, "advance", |state| {
                    state["value"] == "beta" && state["open"] == false && state["animations"] == 0
                })
                .await;
                assert_eq!(advanced["focused"], "advance", "keyboard {keyboard}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn opening_a_parent_select_releases_a_picker_open_in_a_frame() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_framed_selects(&fixture).await;
            let baseline =
                settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            click(&fixture, &tab, 420.0, 116.0).await;
            settle_expression(&fixture, &tab, &framed, |state| state["visible"] == true).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| state["visible"] == true).await;
            let released =
                settle_expression(&fixture, &tab, &framed, |state| restored(state, &baseline))
                    .await;
            assert_eq!(released["visible"], false);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shadow_root_picker_owns_two_effects_until_dismissed() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowed");
            let baseline =
                settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false).await;
            assert_eq!(baseline["animations"], 0);
            let open = |state: &Value| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            };
            click(&fixture, &tab, 120.0, 696.0).await;
            let opened = settle_expression(&fixture, &tab, &shadowed, open).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            click(&fixture, &tab, 120.0, 696.0).await;
            settle_expression(&fixture, &tab, &shadowed, open).await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                restored(state, &baseline)
            })
            .await;
            click(&fixture, &tab, 120.0, 696.0).await;
            settle_expression(&fixture, &tab, &shadowed, open).await;
            click(&fixture, &tab, 700.0, 500.0).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn synthetic_input_neither_cancels_preparation_nor_breaks_an_open_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline =
                settle(&fixture, &tab, "reentrant", |state| state["open"] == false).await;
            click(&fixture, &tab, 320.0, 136.0).await;
            let opened = settle(&fixture, &tab, "reentrant", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle(&fixture, &tab, "reentrant", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;

            inspect(
                &fixture,
                &tab,
                "(() => { const select = document.getElementById('reentrant'); select.value = 'alpha'; select.focus(); return true; })()",
            )
            .await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "reentrant", |state| state["visible"] == true).await;
            inspect(
                &fixture,
                &tab,
                "document.getElementById('next').dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))",
            )
            .await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            let selected = settle(&fixture, &tab, "reentrant", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            assert_eq!(count(&selected, "change:reentrant:true:beta"), 2);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_picker_whose_select_takes_focus_back_is_closed_and_released() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = settle(&fixture, &tab, "refocus", |state| state["open"] == false).await;
            click(&fixture, &tab, 320.0, 56.0).await;
            let closed = settle(&fixture, &tab, "refocus", |state| {
                count(state, "mouseup") == 1 && restored(state, &baseline)
            })
            .await;
            assert_eq!(closed["focused"], "refocus");
            assert_eq!(
                last_activation(&closed, "mousedown:refocus:"),
                "mousedown:refocus:auto:0"
            );
            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "refocus", |state| state["visible"] == true).await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            settle(&fixture, &tab, "refocus", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn keyboard_navigation_starts_after_a_disabled_selected_placeholder() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            for (keys, expected) in [
                (vec![("Enter", "Enter")], "beta"),
                (vec![("ArrowDown", "ArrowDown"), ("Enter", "Enter")], "gamma"),
            ] {
                inspect(
                    &fixture,
                    &tab,
                    "(() => { const select = document.getElementById('placeholder'); select.value = ''; select.focus(); return true; })()",
                )
                .await;
                press(&fixture, &tab, " ", "Space", 0).await;
                settle(&fixture, &tab, "placeholder", |state| {
                    state["open"] == true && state["animations"] == 2
                })
                .await;
                for (key, code) in keys {
                    press(&fixture, &tab, key, code, 0).await;
                }
                let selected = settle(&fixture, &tab, "placeholder", |state| {
                    state["open"] == false && state["animations"] == 0
                })
                .await;
                assert_eq!(selected["value"], expected);
            }
            fixture.runtime.shutdown();
        })
        .await;
}

fn is_picker_registration(message: &Value) -> bool {
    message["method"] == "Page.addScriptToEvaluateOnNewDocument"
        && message["params"]["source"]
            .as_str()
            .is_some_and(|source| source.contains("garconSelectPicker"))
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_page_registers_the_picker_before_release_even_when_registration_fails() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let opening = runtime.clone();
            let mut pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = bounded(read_until(&mut reader, &mut writer, "Target.createTarget")).await;
            reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
            reply(&mut writer, json!({"id":create["id"],"result":{"targetId":"opened"}})).await;
            let mut messages = forward(reader);
            let mut registered = false;
            let mut settled = None;
            loop {
                let message = if settled.is_some() {
                    bounded(messages.recv()).await
                } else {
                    tokio::select! {
                        result = &mut pending => {
                            let result = result.expect("join");
                            if let Err(error) = &result {
                                panic!("the open failed before the debugger was released: {error:?}");
                            }
                            settled = Some(result);
                            continue;
                        }
                        message = bounded(messages.recv()) => message,
                    }
                }
                .expect("the connection stayed open until the debugger release");
                if message["method"] == "Runtime.runIfWaitingForDebugger" {
                    assert_eq!(message["sessionId"], "new");
                    break;
                }
                if is_picker_registration(&message) {
                    assert_eq!(message["sessionId"], "new");
                    assert_eq!(message["params"]["worldName"], "garcon");
                    assert_eq!(message["params"]["runImmediately"], true);
                    registered = true;
                    reply(&mut writer, json!({"id":message["id"],"error":{"code":-32000,"message":"rejected"}})).await;
                    continue;
                }
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            }
            assert!(registered);
            let opened = match settled {
                Some(result) => result,
                None => bounded(pending).await.expect("join"),
            }
            .expect("open");
            assert_eq!(opened.tab.holder, BrowserHolder::User);
            runtime.shutdown();
        })
        .await;
}

async fn attach_frame(writer: &mut tokio::io::DuplexStream, session: &str) {
    reply(writer, json!({"method":"Target.attachedToTarget","sessionId":"session","params":{"sessionId":session,"targetInfo":{"type":"iframe","targetId":session}}})).await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_isolated_frame_registers_the_picker_and_resumes_when_registration_fails() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            attach_frame(&mut writer, "frame").await;
            let mut methods = Vec::new();
            let mut rejected = false;
            loop {
                let message = bounded(read_message(&mut reader)).await;
                assert_eq!(message["sessionId"], "frame");
                let method = message["method"].as_str().expect("method").to_owned();
                if method == "Runtime.runIfWaitingForDebugger" {
                    assert!(rejected, "the frame resumed before its picker registration was rejected");
                    break;
                }
                if is_picker_registration(&message) {
                    assert_eq!(message["params"]["worldName"], "garcon");
                    assert_eq!(message["params"]["runImmediately"], true);
                    rejected = true;
                    reply(&mut writer, json!({"id":message["id"],"error":{"code":-32000,"message":"rejected"}})).await;
                } else if method == "Page.getFrameTree" {
                    reply(&mut writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
                } else {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
                methods.push(method);
            }
            assert_eq!(
                methods,
                [
                    "Page.enable",
                    "Runtime.enable",
                    "Page.setLifecycleEventsEnabled",
                    "Fetch.enable",
                    "Target.setAutoAttach",
                    "Page.addScriptToEvaluateOnNewDocument",
                    "Page.getFrameTree",
                ]
            );
            runtime.shutdown();
        })
        .await;
}

const PROMPT_RELEASE: Duration = Duration::from_secs(3);

fn is_optional_setup(message: &Value) -> bool {
    is_picker_registration(message)
        || message["method"] == "Page.setLifecycleEventsEnabled"
        || (message["method"] == "Runtime.enable" && message["sessionId"] == "frame")
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_page_is_released_while_its_optional_setup_replies_are_withheld() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
            reply(&mut writer, json!({"id":create["id"],"result":{"targetId":"opened"}})).await;
            let withheld = tokio::time::timeout(PROMPT_RELEASE, async {
                let mut withheld = Vec::new();
                loop {
                    let message = super::read_message(&mut reader).await;
                    if message["method"] == "Runtime.runIfWaitingForDebugger" {
                        assert_eq!(message["sessionId"], "new");
                        return withheld;
                    }
                    if is_optional_setup(&message) {
                        withheld.push(message["method"].clone());
                    } else if message.get("id").is_some() {
                        reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    }
                }
            })
            .await
            .expect("the page waited for an optional setup reply before its release");
            assert_eq!(
                withheld,
                ["Page.setLifecycleEventsEnabled", "Page.addScriptToEvaluateOnNewDocument"]
            );
            let opened = tokio::time::timeout(PROMPT_RELEASE, pending)
                .await
                .expect("the open settles promptly")
                .expect("join")
                .expect("open");
            assert_eq!(opened.tab.holder, BrowserHolder::User);
            assert_eq!(testing::pending_calls(&connection), 0);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_isolated_frame_resumes_while_its_optional_setup_replies_are_withheld() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let registration_state = || tab.document.borrow().isolated_sessions["frame"].registration;
            attach_frame(&mut writer, "frame").await;
            let withheld = tokio::time::timeout(PROMPT_RELEASE, async {
                let mut withheld = Vec::new();
                loop {
                    let message = super::read_message(&mut reader).await;
                    assert_eq!(message["sessionId"], "frame");
                    if message["method"] == "Runtime.runIfWaitingForDebugger" {
                        return withheld;
                    }
                    if is_optional_setup(&message) {
                        withheld.push(message);
                    } else if message["method"] == "Page.getFrameTree" {
                        reply(&mut writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
                    } else {
                        reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    }
                }
            })
            .await
            .expect("the frame waited for an optional setup reply before resuming");
            assert_eq!(
                withheld.iter().map(|message| &message["method"]).collect::<Vec<_>>(),
                ["Runtime.enable", "Page.setLifecycleEventsEnabled", "Page.addScriptToEvaluateOnNewDocument"]
            );
            assert!(tab.document.borrow().isolated_sessions["frame"].ready);
            assert!(registration_state() == super::super::tab::PickerRegistration::Pending);
            expect_picker_installation(&mut reader, &mut writer, "frame", &["frame"]).await;
            reply(&mut writer, json!({"id":withheld[2]["id"],"result":{"identifier":"late"}})).await;
            eventually(async || {
                (registration_state() == super::super::tab::PickerRegistration::Registered)
                    .then_some(())
            })
            .await;
            assert_eq!(testing::pending_calls(&connection), 0);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_detached_during_its_setup_and_registration_is_never_resumed() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            attach_frame(&mut writer, "stale").await;
            let registration = await_registration(&mut reader, &mut writer).await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Page.getFrameTree"
            })
            .await;
            let mut messages = forward(reader);
            reply(&mut writer, json!({"method":"Target.detachedFromTarget","sessionId":"session","params":{"sessionId":"stale"}})).await;
            reply(&mut writer, json!({"id":registration["id"],"result":{}})).await;
            reply(&mut writer, json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"stale","url":"http://localhost/"}}}})).await;
            settle_tasks().await;
            assert_eq!(testing::pending_calls(&connection), 0);
            attach_frame(&mut writer, "barrier").await;
            await_barrier(&mut messages, &mut writer, |message| {
                assert_ne!(message["sessionId"], "stale", "a command to the retired session: {message}");
            })
            .await;
            assert!(!tab.document.borrow().isolated_sessions.contains_key("stale"));
            runtime.shutdown();
        })
        .await;
}

fn forward(mut reader: tokio::io::DuplexStream) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    tokio::task::spawn_local(async move {
        let mut bytes = Vec::new();
        while let Ok(byte) = reader.read_u8().await {
            if byte != 0 {
                bytes.push(byte);
                continue;
            }
            let message = garcon_js::json::from_slice(&bytes).expect("request JSON");
            bytes.clear();
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    receiver
}

async fn closes_without_resuming(
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
    session: &str,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(message) = messages.recv().await {
            assert_not_resumed(&message, session);
        }
    })
    .await
    .expect("the closed connection ends the message stream");
}

fn assert_not_resumed(message: &Value, session: &str) {
    assert!(
        message["method"] != "Runtime.runIfWaitingForDebugger" || message["sessionId"] != session,
        "{message}"
    );
}

#[derive(Clone, Copy)]
enum SetupLoss {
    Detach,
    Destroy,
    Crash,
    Close,
}

async fn check_setup_loss(loss: SetupLoss) {
    let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker-loss"));
    let (connection, mut reader, mut writer) = testing::connected();
    super::super::runtime::testing::install_browser(&runtime, connection, "target", "session");
    let opening = runtime.clone();
    let mut pending = tokio::task::spawn_local(async move {
        opening
            .open(
                BrowserOpenRequest {
                    actor: BrowserActor::User,
                    url: None,
                    viewport: None,
                },
                None,
            )
            .await
    });
    let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
    reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
    reply(
        &mut writer,
        json!({"id":create["id"],"result":{"targetId":"opened"}}),
    )
    .await;
    let viewport = await_before_release(&mut reader, &mut writer, |message| {
        message["sessionId"] == "new" && message["method"] == "Emulation.setDeviceMetricsOverride"
    })
    .await;
    reply(&mut writer, json!({"method":"Fetch.requestPaused","sessionId":"new","params":{"requestId":"paused","frameId":"opened","resourceType":"Document","request":{"url":"http://localhost/","method":"GET"}}})).await;
    let mut messages = forward(reader);
    let result = match loss {
        SetupLoss::Close => {
            drop(writer);
            let result = pending.await;
            closes_without_resuming(&mut messages, "new").await;
            result
        }
        SetupLoss::Detach | SetupLoss::Destroy | SetupLoss::Crash => {
            let (events, answered) = match loss {
                SetupLoss::Detach => (
                    vec![
                        json!({"method":"Target.detachedFromTarget","params":{"sessionId":"new","targetId":"opened"}}),
                    ],
                    json!({"id":viewport["id"],"result":{}}),
                ),
                SetupLoss::Destroy => (
                    vec![json!({"method":"Target.targetDestroyed","params":{"targetId":"opened"}})],
                    json!({"id":viewport["id"],"result":{}}),
                ),
                SetupLoss::Crash | SetupLoss::Close => (
                    vec![
                        json!({"method":"Inspector.targetCrashed","sessionId":"new","params":{}}),
                        json!({"method":"Target.targetCrashed","params":{"targetId":"opened","status":"crashed","errorCode":139}}),
                    ],
                    json!({"id":viewport["id"],"error":{"code":-32000,"message":"Target crashed"}}),
                ),
            };
            for event in events {
                reply(&mut writer, event).await;
            }
            reply(&mut writer, answered).await;
            let result = bounded(async {
                loop {
                    tokio::select! {
                        result = &mut pending => break result,
                        Some(message) = messages.recv() => {
                            assert_not_resumed(&message, "new");
                            if message.get("id").is_some() {
                                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                            }
                        }
                    }
                }
            })
            .await;
            attach_frame(&mut writer, "barrier").await;
            await_barrier(&mut messages, &mut writer, |message| {
                assert_not_resumed(message, "new")
            })
            .await;
            result
        }
    };
    assert!(result.expect("join").is_err());
    assert!(runtime.tabs().iter().all(|tab| tab.target_id != "opened"));
    assert_eq!(
        super::super::runtime::testing::buffered_pause_sessions(&runtime),
        0
    );
    runtime.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_detached_during_setup_is_not_published() {
    LocalSet::new()
        .run_until(check_setup_loss(SetupLoss::Detach))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_destroyed_during_setup_is_not_published() {
    LocalSet::new()
        .run_until(check_setup_loss(SetupLoss::Destroy))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_crashed_during_setup_is_not_published() {
    LocalSet::new()
        .run_until(check_setup_loss(SetupLoss::Crash))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_connection_closed_during_setup_fails_the_open() {
    LocalSet::new()
        .run_until(check_setup_loss(SetupLoss::Close))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_isolated_frame_is_not_resumed_when_the_connection_closes_during_registration() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            attach_frame(&mut writer, "frame").await;
            await_registration(&mut reader, &mut writer).await;
            let mut messages = forward(reader);
            drop(writer);
            closes_without_resuming(&mut messages, "frame").await;
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_isolated_frame_is_not_resumed_after_its_page_detaches() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            attach_frame(&mut writer, "frame").await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Page.getFrameTree"
            })
            .await;
            let mut bytes = Vec::new();
            for message in [
                json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}}),
                json!({"method":"Target.detachedFromTarget","params":{"sessionId":"session","targetId":"target"}}),
            ] {
                bytes.extend(serde_json::to_vec(&message).expect("message"));
                bytes.push(0);
            }
            writer.write_all(&bytes).await.expect("write");
            eventually(async || tab.is_closed().then_some(())).await;
            let opening = runtime.clone();
            let _barrier = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            loop {
                let message = read_message(&mut reader).await;
                assert_not_resumed(&message, "frame");
                if message["method"] == "Target.createTarget" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            assert!(tab.document.borrow().isolated_sessions.is_empty());
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_press_after_focus_inside_the_same_shadow_root_paints_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowed");
            let baseline =
                settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false).await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 300.0, 692.0).await;
            settle_expression(
                &fixture,
                &tab,
                "document.getElementById('host').shadowRoot.activeElement?.id ?? null",
                |focused| focused == "shadowInput",
            )
            .await;
            click(&fixture, &tab, 120.0, 696.0).await;
            let opened = settle_expression(&fixture, &tab, &shadowed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn document_mutations_during_activation_keep_the_picker_prepared() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = settle(&fixture, &tab, "mutator", |state| state["open"] == false).await;
            click(&fixture, &tab, 320.0, 216.0).await;
            let opened = settle(&fixture, &tab, "mutator", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle(&fixture, &tab, "mutator", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "mutator", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "mutator", |state| {
                restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn synthetic_lifecycle_events_neither_cancel_nor_dismiss_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline =
                settle(&fixture, &tab, "lifecycle", |state| state["open"] == false).await;
            click(&fixture, &tab, 320.0, 276.0).await;
            let open = |state: &Value| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            };
            settle(&fixture, &tab, "lifecycle", open).await;
            inspect(
                &fixture,
                &tab,
                "(() => { document.getElementById('lifecycle').dispatchEvent(new Event('pagehide', { bubbles: true })); dispatchEvent(new PageTransitionEvent('pagehide')); document.dispatchEvent(new Event('visibilitychange')); return true; })()",
            )
            .await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let state = inspect(&fixture, &tab, &probe("lifecycle")).await;
            assert!(open(&state), "{state}");
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "lifecycle", |state| restored(state, &baseline)).await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn open_framed_selects(fixture: &Fixture) -> (BrowserTab, String) {
    let origin = serve(Rc::new(|path: &str| match path {
        "/child" => html(&selects_page()),
        _ => html(&selects_page().replace(
            "<div id=\"host\"></div>",
            "<div id=\"host\"></div><iframe id=\"child\" src=\"/child\" style=\"position: fixed; left: 300px; top: 60px; width: 400px; height: 360px; border: 0\"></iframe>",
        )),
    }))
    .await;
    let tab = open_as(fixture, BrowserActor::User, &format!("{origin}/")).await;
    let framed = format!(
        "document.getElementById('child').contentWindow.eval({})",
        serde_json::to_string(&probe("choice")).expect("probe")
    );
    (tab, framed)
}

#[tokio::test(flavor = "current_thread")]
async fn options_loaded_after_opening_appear_and_can_be_chosen() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            for (id, y, expected) in [
                ("loadingEmpty", 336.0, "beta"),
                ("loadingPlaceholder", 396.0, "alpha"),
            ] {
                click(&fixture, &tab, 320.0, y).await;
                let opened = settle(&fixture, &tab, id, |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                let (x, y) = (
                    opened["x"].as_f64().expect("x"),
                    opened["y"].as_f64().expect("y"),
                );
                click(&fixture, &tab, x, y).await;
                let selected = settle(&fixture, &tab, id, |state| {
                    state["value"] == expected && state["open"] == false && state["animations"] == 0
                })
                .await;
                assert_eq!(selected["appearance"], "auto", "{id}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn page_focus_listeners_that_stop_propagation_do_not_hide_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            for stopper in [
                "document.addEventListener('focus', (event) => event.stopPropagation(), true)",
                "document.getElementById('choice').addEventListener('focus', (event) => event.stopImmediatePropagation(), true)",
            ] {
                let tab = open_selects(&fixture).await;
                let baseline = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;
                inspect(&fixture, &tab, stopper).await;
                click(&fixture, &tab, 120.0, 56.0).await;
                let opened = settle(&fixture, &tab, "choice", |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                let (x, y) = (
                    opened["x"].as_f64().expect("x"),
                    opened["y"].as_f64().expect("y"),
                );
                click(&fixture, &tab, x, y).await;
                settle(&fixture, &tab, "choice", |state| {
                    state["value"] == "beta" && restored(state, &baseline)
                })
                .await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hiding_or_inerting_the_embedding_frame_releases_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_framed_selects(&fixture).await;
            let baseline =
                settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            for (invalidate, restore) in [
                (
                    "document.getElementById('child').style.visibility = 'hidden'",
                    "document.getElementById('child').style.visibility = ''",
                ),
                (
                    "document.getElementById('child').style.contentVisibility = 'hidden'",
                    "document.getElementById('child').style.contentVisibility = ''",
                ),
                (
                    "document.getElementById('child').inert = true",
                    "document.getElementById('child').inert = false",
                ),
            ] {
                click(&fixture, &tab, 420.0, 116.0).await;
                settle_expression(&fixture, &tab, &framed, |state| {
                    state["visible"] == true && state["animations"] == 2
                })
                .await;
                inspect(&fixture, &tab, invalidate).await;
                settle_expression(&fixture, &tab, &framed, |state| state["animations"] == 0).await;
                inspect(&fixture, &tab, restore).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let state = inspect(&fixture, &tab, &framed).await;
                assert!(restored(&state, &baseline), "{restore}: {state}");
                assert_eq!(state["visible"], false, "{restore}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_activations_after_preparation_restore_the_control() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;
            inspect(
                &fixture,
                &tab,
                "(() => { const select = document.getElementById('choice'); select.addEventListener('mousedown', (event) => event.preventDefault()); select.addEventListener('keydown', (event) => { if (event.key === ' ') event.preventDefault(); }); select.focus(); return true; })()",
            )
            .await;
            click(&fixture, &tab, 120.0, 56.0).await;
            let pressed = settle(&fixture, &tab, "choice", |state| {
                count(state, "mouseup") == 1 && restored(state, &baseline)
            })
            .await;
            assert_eq!(
                last_activation(&pressed, "mousedown:choice:"),
                "mousedown:choice:base-select:2"
            );
            press(&fixture, &tab, " ", "Space", 0).await;
            let keyed = settle(&fixture, &tab, "choice", |state| {
                count(state, "keyup") == 1 && restored(state, &baseline)
            })
            .await;
            assert_eq!(
                last_activation(&keyed, "keydown:choice:"),
                "keydown:choice:base-select:2"
            );
            assert_eq!(keyed["value"], "alpha");
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn pickers_awaiting_options_release_when_hidden_inert_or_unfocused() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let reset = |manual: bool| {
                format!(
                    "(() => {{ const select = document.getElementById('loadingPlaceholder'); const placeholder = new Option('Loading', '', true, true); placeholder.disabled = true; select.replaceChildren(placeholder); delete select.dataset.loaded; if ({manual}) select.dataset.manual = 'true'; else delete select.dataset.manual; document.activeElement.blur(); return true; }})()"
                )
            };
            let populate = "(() => { const select = document.getElementById('loadingPlaceholder'); select.add(new Option('Alpha', 'alpha')); select.add(new Option('Beta', 'beta')); return true; })()";
            let awaiting = |state: &Value| {
                state["open"] == true && state["animations"] == 2 && state["enabled"] == 0
            };
            let populated = |state: &Value| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            };
            let cases = [
                (
                    "document.getElementById('loadingPlaceholder').style.visibility = 'hidden'",
                    "document.getElementById('loadingPlaceholder').style.visibility = ''",
                ),
                ("document.body.inert = true", "document.body.inert = false"),
                (
                    "document.getElementById('next').focus()",
                    "document.activeElement.blur()",
                ),
            ];
            for (invalidate, restore) in cases {
                inspect(&fixture, &tab, &reset(true)).await;
                let baseline =
                    settle(&fixture, &tab, "loadingPlaceholder", |state| state["open"] == false)
                        .await;
                click(&fixture, &tab, 320.0, 396.0).await;
                settle(&fixture, &tab, "loadingPlaceholder", awaiting).await;
                inspect(&fixture, &tab, invalidate).await;
                settle(&fixture, &tab, "loadingPlaceholder", |state| state["animations"] == 0)
                    .await;
                inspect(&fixture, &tab, restore).await;
                inspect(&fixture, &tab, populate).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let state = inspect(&fixture, &tab, &probe("loadingPlaceholder")).await;
                assert!(restored(&state, &baseline), "{invalidate}: {state}");
                assert_eq!(state["visible"], false, "{invalidate}");
                assert_eq!(state["enabled"], 2, "{invalidate}");
            }
            for (invalidate, restore) in &cases[..2] {
                inspect(&fixture, &tab, &reset(false)).await;
                let baseline =
                    settle(&fixture, &tab, "loadingPlaceholder", |state| state["open"] == false)
                        .await;
                click(&fixture, &tab, 320.0, 396.0).await;
                settle(&fixture, &tab, "loadingPlaceholder", populated).await;
                inspect(&fixture, &tab, invalidate).await;
                settle(&fixture, &tab, "loadingPlaceholder", |state| state["animations"] == 0)
                    .await;
                inspect(&fixture, &tab, restore).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let state = inspect(&fixture, &tab, &probe("loadingPlaceholder")).await;
                assert!(restored(&state, &baseline), "{restore}: {state}");
                assert_eq!(state["visible"], false, "{restore}");
            }

            let (tab, _) = open_framed_selects(&fixture).await;
            let child = "document.getElementById('child').contentWindow";
            let framed = format!(
                "{child}.eval({})",
                serde_json::to_string(&probe("loadingEmpty")).expect("probe")
            );
            let baseline =
                settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            inspect(
                &fixture,
                &tab,
                &format!("{child}.document.getElementById('loadingEmpty').dataset.manual = 'true'"),
            )
            .await;
            click(&fixture, &tab, 620.0, 396.0).await;
            settle_expression(&fixture, &tab, &framed, awaiting).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", populated).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["animations"] == 0 && state["open"] == false
            })
            .await;
            inspect(
                &fixture,
                &tab,
                &format!("(() => {{ const select = {child}.document.getElementById('loadingEmpty'); select.add(new Option('Alpha', 'alpha')); select.add(new Option('Beta', 'beta')); return true; }})()"),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            let state = inspect(&fixture, &tab, &framed).await;
            assert!(restored(&state, &baseline), "{state}");
            assert_eq!(state["visible"], false);
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn replacing_a_focused_loading_option_keeps_the_picker_usable() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let baseline =
                settle(&fixture, &tab, "replacing", |state| state["open"] == false).await;
            click(&fixture, &tab, 320.0, 456.0).await;
            let opened = settle(&fixture, &tab, "replacing", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle(&fixture, &tab, "replacing", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn shadow_root_focus_listeners_that_stop_propagation_do_not_hide_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowed");
            for stopper in [
                "document.getElementById('host').shadowRoot.addEventListener('focus', (event) => event.stopPropagation(), true)",
                "document.getElementById('host').shadowRoot.getElementById('shadowed').addEventListener('focus', (event) => event.stopImmediatePropagation(), true)",
            ] {
                let tab = open_selects(&fixture).await;
                let baseline =
                    settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false)
                        .await;
                inspect(&fixture, &tab, stopper).await;
                click(&fixture, &tab, 300.0, 692.0).await;
                settle_expression(
                    &fixture,
                    &tab,
                    "document.getElementById('host').shadowRoot.activeElement?.id ?? null",
                    |focused| focused == "shadowInput",
                )
                .await;
                click(&fixture, &tab, 120.0, 696.0).await;
                let opened = settle_expression(&fixture, &tab, &shadowed, |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                let (x, y) = (
                    opened["x"].as_f64().expect("x"),
                    opened["y"].as_f64().expect("y"),
                );
                click(&fixture, &tab, x, y).await;
                settle_expression(&fixture, &tab, &shadowed, |state| {
                    state["value"] == "beta" && restored(state, &baseline)
                })
                .await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn every_arrow_key_opens_a_select_whose_control_is_already_base_select() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(
                &fixture,
                &tab,
                "document.getElementById('baseControl').focus()",
            )
            .await;
            let baseline = settle(&fixture, &tab, "baseControl", |state| {
                state["open"] == false
            })
            .await;
            assert_eq!(baseline["appearance"], "base-select");
            for key in ["ArrowDown", "ArrowRight", "ArrowLeft", "ArrowUp"] {
                press(&fixture, &tab, key, key, 0).await;
                settle(&fixture, &tab, "baseControl", |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                press(&fixture, &tab, "Escape", "Escape", 0).await;
                settle(&fixture, &tab, "baseControl", |state| {
                    restored(state, &baseline)
                })
                .await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

const PAINTED_ROW: i64 = 40;

const GREEN_RUN_DECODER: &str = "async (data) => {
  const bytes = Uint8Array.from(atob(data), (character) => character.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
  const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
  const context = canvas.getContext('2d');
  context.drawImage(bitmap, 0, 0);
  const pixels = context.getImageData(0, 0, bitmap.width, bitmap.height).data;
  let longest = 0;
  for (let y = 0; y < bitmap.height; y++) {
    let run = 0;
    for (let x = 0; x < bitmap.width; x++) {
      const offset = (y * bitmap.width + x) * 4;
      const green = pixels[offset] < 60 && Math.abs(pixels[offset + 1] - 200) < 60 && pixels[offset + 2] < 60;
      run = green ? run + 1 : 0;
      longest = Math.max(longest, run);
    }
  }
  return longest;
}";

async fn watch_frames(fixture: &Fixture, tab: &BrowserTab) {
    fixture
        .runtime
        .watch(
            BrowserWatchRequest {
                target: target(tab),
                watching: true,
            },
            fixture.sink.clone(),
        )
        .await
        .expect("watch");
}

async fn green_run(fixture: &Fixture, tab: &BrowserTab) -> Option<i64> {
    let data = fixture
        .sink
        .frames
        .borrow()
        .iter()
        .rev()
        .find(|frame| frame.tab_id == tab.tab_id)
        .map(|frame| frame.data_base64.clone())?;
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)?;
    let connection = Rc::clone(&fixture.runtime.browser()?.connection);
    let world = connection
        .call(
            Some(&live.session_id),
            "Page.createIsolatedWorld",
            json!({"frameId": live.target_id, "worldName": "garcon-test-decoder"}),
        )
        .await
        .ok()?;
    let expression = format!(
        "({GREEN_RUN_DECODER})({})",
        serde_json::to_string(&data).expect("frame data")
    );
    let reply = connection
        .call(
            Some(&live.session_id),
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": world["executionContextId"], "awaitPromise": true, "returnByValue": true}),
        )
        .await
        .ok()?;
    reply["result"]["value"].as_i64()
}

async fn painted(fixture: &Fixture, tab: &BrowserTab, condition: impl Fn(i64) -> bool) -> i64 {
    let mut last = None;
    for _ in 0..100 {
        if let Some(run) = green_run(fixture, tab).await {
            if condition(run) {
                return run;
            }
            last = Some(run);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no preview frame matched within 10 s; last green run {last:?}");
}

async fn open_inert_frame_page(fixture: &Fixture) -> (BrowserTab, String) {
    let origin = serve(Rc::new(|path: &str| match path {
        "/child" => html(&selects_page()),
        _ => html(
            "<title>Frames</title><style>body { margin: 0 }</style><div id=\"frameHost\"><iframe id=\"child\" src=\"/child\" style=\"position: fixed; left: 300px; top: 60px; width: 400px; height: 360px; border: 0\"></iframe></div><script>document.getElementById('frameHost').attachShadow({ mode: 'open' }).innerHTML = '<div id=\"wrapper\"><slot></slot></div>';</script>",
        ),
    }))
    .await;
    let tab = open_as(fixture, BrowserActor::User, &format!("{origin}/")).await;
    let framed = format!(
        "document.getElementById('child').contentWindow.eval({})",
        serde_json::to_string(&probe("choice")).expect("probe")
    );
    (tab, framed)
}

#[tokio::test(flavor = "current_thread")]
async fn frames_made_inert_through_slots_or_css_release_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_inert_frame_page(&fixture).await;
            let baseline =
                settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            for (invalidate, restore) in [
                (
                    "document.getElementById('frameHost').shadowRoot.getElementById('wrapper').inert = true",
                    "document.getElementById('frameHost').shadowRoot.getElementById('wrapper').inert = false",
                ),
                (
                    "document.getElementById('child').style.interactivity = 'inert'",
                    "document.getElementById('child').style.interactivity = ''",
                ),
            ] {
                click(&fixture, &tab, 420.0, 116.0).await;
                settle_expression(&fixture, &tab, &framed, |state| {
                    state["visible"] == true && state["animations"] == 2
                })
                .await;
                inspect(&fixture, &tab, invalidate).await;
                settle_expression(&fixture, &tab, &framed, |state| state["animations"] == 0).await;
                inspect(&fixture, &tab, restore).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let state = inspect(&fixture, &tab, &framed).await;
                assert!(restored(&state, &baseline), "{restore}: {state}");
                assert_eq!(state["visible"], false, "{restore}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_modal_dialog_inside_an_inert_container_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let page = format!(
                "<!doctype html><title>Dialog</title><style>option[value=\"beta\"] {{ background: rgb(0, 200, 0); }}</style><div inert><dialog id=\"modal\"><select id=\"dialogSelect\"><option value=\"alpha\">Alpha</option><option value=\"beta\">Beta</option></select></dialog></div>{RECORDER}<script>document.getElementById('modal').showModal();</script>"
            );
            let origin = serve(Rc::new(move |_: &str| html(&page))).await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            let baseline =
                settle(&fixture, &tab, "dialogSelect", |state| state["open"] == false).await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            let (x, y) = (
                baseline["center"]["x"].as_f64().expect("x"),
                baseline["center"]["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            let opened = settle(&fixture, &tab, "dialogSelect", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle(&fixture, &tab, "dialogSelect", |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn shadow_root_loading_pickers_release_when_an_outside_control_takes_focus() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            for (id, y) in [("shadowLoading", 696.0), ("shadowReplacing", 756.0)] {
                let shadowed = probe_in("document.getElementById('host').shadowRoot", id);
                let baseline =
                    settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false)
                        .await;
                click(&fixture, &tab, 480.0, y).await;
                settle_expression(&fixture, &tab, &shadowed, |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                inspect(&fixture, &tab, "document.getElementById('next').focus()").await;
                settle_expression(&fixture, &tab, &shadowed, |state| {
                    restored(state, &baseline)
                })
                .await;
                inspect(&fixture, &tab, "document.activeElement.blur()").await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_changes_to_the_focused_option_keep_the_picker_usable() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let reset = "(() => { const select = document.getElementById('mutable'); select.replaceChildren(new Option('Alpha', 'alpha', true, true), new Option('Beta', 'beta'), new Option('Gamma', 'gamma')); document.activeElement.blur(); return true; })()";
            inspect(&fixture, &tab, reset).await;
            let baseline = settle(&fixture, &tab, "mutable", |state| state["open"] == false).await;
            for (mutation, expected) in [
                ("document.getElementById('mutable').options[0].disabled = true", "beta"),
                ("document.getElementById('mutable').options[0].hidden = true", "beta"),
                ("(() => { const select = document.getElementById('mutable'); select.append(select.options[0]); return true; })()", "gamma"),
            ] {
                inspect(&fixture, &tab, reset).await;
                click(&fixture, &tab, 320.0, 576.0).await;
                settle(&fixture, &tab, "mutable", |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                inspect(&fixture, &tab, mutation).await;
                tokio::time::sleep(Duration::from_millis(600)).await;
                let opened = inspect(&fixture, &tab, &probe("mutable")).await;
                assert!(
                    opened["open"] == true && opened["visible"] == true && opened["animations"] == 2,
                    "{mutation}: {opened}"
                );
                let (x, y) = (
                    opened["x"].as_f64().expect("x"),
                    opened["y"].as_f64().expect("y"),
                );
                click(&fixture, &tab, x, y).await;
                settle(&fixture, &tab, "mutable", |state| {
                    state["value"] == expected && restored(state, &baseline)
                })
                .await;
            }
            inspect(&fixture, &tab, reset).await;
            click(&fixture, &tab, 320.0, 576.0).await;
            settle(&fixture, &tab, "mutable", |state| state["visible"] == true).await;
            inspect(&fixture, &tab, "document.getElementById('next').focus()").await;
            settle(&fixture, &tab, "mutable", |state| restored(state, &baseline)).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shadow_root_stopping_the_propagation_of_every_focus_event_still_paints_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowed");
            let baseline =
                settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false).await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            inspect(
                &fixture,
                &tab,
                "(() => { const root = document.getElementById('host').shadowRoot; for (const type of ['focus', 'focusin', 'DOMFocusIn', 'blur', 'focusout', 'DOMFocusOut']) root.addEventListener(type, (event) => event.stopPropagation(), true); return true; })()",
            )
            .await;
            click(&fixture, &tab, 300.0, 692.0).await;
            settle_expression(
                &fixture,
                &tab,
                "document.getElementById('host').shadowRoot.activeElement?.id ?? null",
                |focused| focused == "shadowInput",
            )
            .await;
            click(&fixture, &tab, 120.0, 696.0).await;
            let opened = settle_expression(&fixture, &tab, &shadowed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

const CONTRAST_DECODER: &str = "async (data, region) => {
  const bytes = Uint8Array.from(atob(data), (character) => character.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
  const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
  const context = canvas.getContext('2d');
  context.drawImage(bitmap, 0, 0);
  const pixels = context.getImageData(region.x, region.y, region.width, region.height).data;
  let bright = 0;
  let dark = 0;
  for (let offset = 0; offset < pixels.length; offset += 4) {
    const level = Math.min(pixels[offset], pixels[offset + 1], pixels[offset + 2]);
    const peak = Math.max(pixels[offset], pixels[offset + 1], pixels[offset + 2]);
    if (level > 140) bright += 1;
    if (peak < 60) dark += 1;
  }
  return { bright, dark };
}";

fn latest_frame_seq(fixture: &Fixture, tab: &BrowserTab) -> Option<u64> {
    fixture
        .sink
        .frames
        .borrow()
        .iter()
        .rev()
        .find(|frame| frame.tab_id == tab.tab_id)
        .map(|frame| frame.seq)
}

async fn painted_contrast(
    fixture: &Fixture,
    tab: &BrowserTab,
    option: &Value,
    frame: impl Fn(u64) -> bool,
) -> Option<(i64, i64)> {
    let (data, scale) = fixture
        .sink
        .frames
        .borrow()
        .iter()
        .rev()
        .find(|candidate| candidate.tab_id == tab.tab_id && frame(candidate.seq))
        .map(|frame| {
            (
                frame.data_base64.clone(),
                f64::from(frame.width) / frame.viewport_width,
            )
        })?;
    let pixel = |key: &str| (option[key].as_f64().unwrap_or_default() * scale).round();
    let region = json!({"x": pixel("x"), "y": pixel("y"), "width": pixel("width").max(1.0), "height": pixel("height").max(1.0)});
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)?;
    let connection = Rc::clone(&fixture.runtime.browser()?.connection);
    let world = connection
        .call(
            Some(&live.session_id),
            "Page.createIsolatedWorld",
            json!({"frameId": live.target_id, "worldName": "garcon-test-decoder"}),
        )
        .await
        .ok()?;
    let expression = format!(
        "({CONTRAST_DECODER})({}, {region})",
        serde_json::to_string(&data).expect("frame data")
    );
    let reply = connection
        .call(
            Some(&live.session_id),
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": world["executionContextId"], "awaitPromise": true, "returnByValue": true}),
        )
        .await
        .ok()?;
    let value = &reply["result"]["value"];
    Some((value["bright"].as_i64()?, value["dark"].as_i64()?))
}

#[tokio::test(flavor = "current_thread")]
async fn option_text_stays_readable_in_the_picker_despite_control_styles() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            watch_frames(&fixture, &tab).await;
            let readable =
                |(bright, dark): (i64, i64)| bright.min(dark) >= 20 && bright.max(dark) >= 500;
            for (id, x, y) in [
                ("dark", 1080.0, 56.0),
                ("darkControl", 680.0, 56.0),
                ("importantPicker", 680.0, 576.0),
                ("oklchDark", 1080.0, 196.0),
                ("indented", 1080.0, 336.0),
                ("grayText", 1080.0, 476.0),
                ("whiteBlack", 1080.0, 616.0),
                ("focusBackground", 1080.0, 756.0),
                ("focusOpaque", 880.0, 56.0),
                ("focusTransparent", 880.0, 196.0),
                ("nearlyOpaque", 480.0, 456.0),
                ("oklchOpaque", 480.0, 556.0),
            ] {
                let baseline = settle(&fixture, &tab, id, |state| state["open"] == false).await;
                let before = eventually(async || latest_frame_seq(&fixture, &tab)).await;
                click(&fixture, &tab, x, y).await;
                let opened = settle(&fixture, &tab, id, |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                let closed = painted_contrast(&fixture, &tab, &opened["box"], |seq| seq == before)
                    .await
                    .expect("the frame captured before activation");
                assert!(
                    !readable(closed),
                    "{id}: closed frame already passes: {closed:?}"
                );
                let mut last = None;
                for _ in 0..100 {
                    last =
                        painted_contrast(&fixture, &tab, &opened["box"], |seq| seq > before).await;
                    if last.is_some_and(readable) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                assert!(
                    last.is_some_and(readable),
                    "{id}: option text and background contrast after opening: {last:?}"
                );
                press(&fixture, &tab, "Escape", "Escape", 0).await;
                settle(&fixture, &tab, id, |state| restored(state, &baseline)).await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

const PICKER_COLOURS_PAGE: &str = "<!doctype html><html><head><title>Colours</title><style>
body { margin: 0; background: rgb(32, 48, 64); }
select { position: fixed; top: 40px; width: 160px; height: 32px; background: black; color: white; }
#importantText::picker(select) { color: black !important; }
#hoverPicker::picker(select) { color: inherit; }
#hoverPicker:hover::picker(select) { background: white !important; color: black; }
#translucentText { color: color(srgb 0.9 0.9 0.9 / 0.6); }
#translucentText option { color: white; }
</style></head><body>
<select id=\"importantText\" style=\"left: 40px\"><option value=\"first\">First</option><option value=\"second\">Second</option></select>
<select id=\"hoverPicker\" style=\"left: 400px\"><option value=\"first\">First</option><option value=\"second\">Second</option></select>
<select id=\"translucentText\" style=\"left: 760px\"><option value=\"first\">First</option><option value=\"second\">Second</option></select>
<script>window.log = [];</script></body></html>";

fn picker_colours(id: &str) -> String {
    format!(
        "(() => {{ const picker = getComputedStyle(document.getElementById('{id}'), '::picker(select)'); return {{ state: {}, background: picker.backgroundColor, color: picker.color }}; }})()",
        probe(id)
    )
}

async fn readable_after(fixture: &Fixture, tab: &BrowserTab, option: &Value, after: u64) {
    let readable = |(bright, dark): (i64, i64)| bright.min(dark) >= 20 && bright.max(dark) >= 500;
    let mut last = None;
    for _ in 0..100 {
        last = painted_contrast(fixture, tab, option, |seq| seq > after).await;
        if last.is_some_and(readable) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("option text and background contrast: {last:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn picker_colours_follow_important_author_declarations_while_open() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_: &str| html(PICKER_COLOURS_PAGE))).await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Colours" && !current.loading)
            })
            .await;
            watch_frames(&fixture, &tab).await;
            let open = |state: &Value| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            };

            let before = eventually(async || latest_frame_seq(&fixture, &tab)).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            let opened = settle_expression(
                &fixture,
                &tab,
                &picker_colours("importantText"),
                |colours| open(&colours["state"]),
            )
            .await;
            readable_after(&fixture, &tab, &opened["state"]["box"], before).await;
            assert_eq!(opened["color"], "rgb(0, 0, 0)", "{opened}");
            assert_ne!(opened["background"], "rgb(0, 0, 0)", "{opened}");
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "importantText", |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;

            let before = eventually(async || latest_frame_seq(&fixture, &tab)).await;
            click(&fixture, &tab, 840.0, 56.0).await;
            let translucent = settle_expression(
                &fixture,
                &tab,
                &picker_colours("translucentText"),
                |colours| open(&colours["state"]),
            )
            .await;
            readable_after(&fixture, &tab, &translucent["state"]["box"], before).await;
            assert_eq!(translucent["background"], "rgb(0, 0, 0)", "{translucent}");
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "translucentText", |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;

            click(&fixture, &tab, 480.0, 56.0).await;
            let hovered =
                settle_expression(&fixture, &tab, &picker_colours("hoverPicker"), |colours| {
                    open(&colours["state"])
                })
                .await;
            assert_eq!(hovered["background"], "rgb(255, 255, 255)", "{hovered}");
            let moved = eventually(async || latest_frame_seq(&fixture, &tab)).await;
            send(
                &fixture,
                &tab,
                BrowserInputEvent::Mouse {
                    action: BrowserMouseAction::Move,
                    x: 1000.0,
                    y: 700.0,
                    button: BrowserMouseButton::None,
                    buttons: 0,
                    click_count: 0,
                    modifiers: 0,
                },
            )
            .await;
            let left =
                settle_expression(&fixture, &tab, &picker_colours("hoverPicker"), |colours| {
                    open(&colours["state"]) && colours["background"] == "rgb(0, 0, 0)"
                })
                .await;
            assert_eq!(left["color"], "rgb(255, 255, 255)", "{left}");
            readable_after(&fixture, &tab, &left["state"]["box"], moved).await;
            fixture.runtime.shutdown();
        })
        .await;
}

const WIDE_SELECT_PAGE: &str = "<!doctype html><html><head><title>Wide</title><style>
body { margin: 8px; background: rgb(32, 48, 64); }
select { display: block; width: 100%; height: 32px; }
option[value=\"beta\"] { background: rgb(0, 200, 0); }
</style></head><body><select id=\"wide\"><option value=\"alpha\">Alpha</option><option value=\"beta\">Beta</option></select>
<script>
window.log = [];
addEventListener('resize', () => log.push(`resize:${innerWidth}`));
addEventListener('keydown', (event) => log.push(`keydown:${event.key}:${innerWidth}`));
</script></body></html>";

const HORIZONTAL_FIT: &str = "(() => {
  const root = document.documentElement;
  const own = document.getElementById('wide').getBoundingClientRect();
  return { animations: document.getAnimations().length, right: own.right, viewport: root.clientWidth, overflow: root.scrollWidth > root.clientWidth };
})()";

async fn resize_viewport(fixture: &Fixture, tab: &BrowserTab, width: u32) {
    fixture
        .runtime
        .resize(garcon_contract::browser::BrowserResizeRequest {
            target: target(tab),
            viewport: garcon_contract::browser::BrowserViewport {
                width,
                height: 600,
                device_scale_factor: 1.0,
            },
        })
        .await
        .expect("resize");
}

fn latest_frame_scale(fixture: &Fixture, tab: &BrowserTab, viewport: f64) -> Option<f64> {
    fixture
        .sink
        .frames
        .borrow()
        .iter()
        .rev()
        .find(|frame| frame.tab_id == tab.tab_id && frame.viewport_width == viewport)
        .map(|frame| f64::from(frame.width) / frame.viewport_width)
}

#[tokio::test(flavor = "current_thread")]
async fn resizing_the_viewport_releases_an_open_picker_held_at_the_old_width() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_: &str| html(WIDE_SELECT_PAGE))).await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Wide" && !current.loading)
            })
            .await;
            watch_frames(&fixture, &tab).await;
            resize_viewport(&fixture, &tab, 800).await;
            settle(&fixture, &tab, "wide", |state| {
                state["open"] == false && state["width"] == 784
            })
            .await;
            click(&fixture, &tab, 400.0, 24.0).await;
            settle(&fixture, &tab, "wide", |state| {
                state["open"] == true
                    && state["visible"] == true
                    && state["animations"] == 2
                    && state["width"] == 784
            })
            .await;

            resize_viewport(&fixture, &tab, 300).await;
            let fitted = settle_expression(&fixture, &tab, HORIZONTAL_FIT, |state| {
                state["animations"] == 0 && state["overflow"] == false
            })
            .await;
            assert_eq!(fitted["viewport"], 300, "{fitted}");
            assert!(
                fitted["right"].as_f64().expect("right") <= 292.0,
                "the control overflows the resized viewport: {fitted}"
            );

            let closed = settle(&fixture, &tab, "wide", |state| state["open"] == false).await;
            assert_eq!(closed["width"], 284, "{closed}");
            click(&fixture, &tab, 150.0, 24.0).await;
            let reopened = settle(&fixture, &tab, "wide", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            assert_eq!(reopened["width"], 284, "{reopened}");
            assert!(
                reopened["box"]["width"].as_f64().expect("option width") <= 284.0,
                "{reopened}"
            );
            let scale = eventually(async || latest_frame_scale(&fixture, &tab, 300.0)).await;
            painted(&fixture, &tab, |run| {
                run >= PAINTED_ROW && run as f64 <= 300.0 * scale
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

const RESPONSIVE_FRAME_PAGE: &str = "<!doctype html><html><head><title>Wide</title><style>
body { margin: 8px; background: rgb(32, 48, 64); }
iframe { display: block; width: 100%; height: 400px; border: 0; }
</style></head><body><iframe id=\"child\" src=\"/child\"></iframe></body></html>";

async fn check_queued_resize(framed: bool) {
    let Some(fixture) = start_fixture().await else {
        return;
    };
    let origin = serve(Rc::new(move |path: &str| match path {
        "/child" => html(WIDE_SELECT_PAGE),
        _ if framed => html(RESPONSIVE_FRAME_PAGE),
        _ => html(WIDE_SELECT_PAGE),
    }))
    .await;
    let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
    eventually(async || {
        current_tab(&fixture.runtime, &tab.tab_id)
            .await
            .filter(|current| current.title == "Wide" && !current.loading)
    })
    .await;
    let scoped = |expression: &str| {
        if framed {
            format!(
                "document.getElementById('child').contentWindow.eval({})",
                serde_json::to_string(expression).expect("expression")
            )
        } else {
            expression.to_owned()
        }
    };
    let state = scoped(&probe("wide"));
    let inset: u32 = if framed { 16 } else { 0 };
    let row = 24.0 + f64::from(inset) / 2.0;
    watch_frames(&fixture, &tab).await;
    resize_viewport(&fixture, &tab, 800).await;
    settle_expression(&fixture, &tab, &state, |state| {
        state["width"] == 784 - inset
    })
    .await;
    click(&fixture, &tab, 400.0, row).await;
    settle_expression(&fixture, &tab, &state, |state| {
        state["open"] == true && state["animations"] == 2
    })
    .await;
    press(&fixture, &tab, "Escape", "Escape", 0).await;
    let closed = |state: &Value| {
        state["open"] == false && state["animations"] == 0 && state["focused"] == "wide"
    };
    settle_expression(&fixture, &tab, &state, closed).await;

    let mut races = 0;
    for attempt in 0..12 {
        let width: u32 = if attempt % 2 == 0 { 450 } else { 500 };
        let inner = width - inset;
        let (keyed, resized) = (format!("keydown: :{inner}"), format!("resize:{inner}"));
        inspect(&fixture, &tab, &scoped("log.length = 0")).await;
        resize_viewport(&fixture, &tab, width).await;
        press(&fixture, &tab, " ", "Space", 0).await;
        let observed = settle_expression(&fixture, &tab, &state, |state| {
            count(state, &resized) == 1
                && state["log"].as_array().is_some_and(|log| {
                    log.iter().any(|item| {
                        item.as_str()
                            .is_some_and(|item| item.starts_with("keydown: :"))
                    })
                })
        })
        .await;
        let log = observed["log"].as_array().expect("log");
        let position = |entry: &str| log.iter().position(|item| item == entry);
        if position(&keyed).is_some_and(|key| Some(key) < position(&resized)) {
            races += 1;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let held = inspect(&fixture, &tab, &state).await;
            assert!(
                held["open"] == true && held["visible"] == true && held["animations"] == 2,
                "a resize event queued before the opening key released the picker: {held}"
            );
            assert_eq!(held["width"], inner - 16, "{held}");
            if races == 1 {
                let scale =
                    eventually(async || latest_frame_scale(&fixture, &tab, f64::from(width))).await;
                painted(&fixture, &tab, |run| {
                    run >= PAINTED_ROW && run as f64 <= f64::from(inner) * scale
                })
                .await;
            }
        }
        press(&fixture, &tab, "Escape", "Escape", 0).await;
        settle_expression(&fixture, &tab, &state, closed).await;
    }
    assert!(races > 0, "no opening key preceded its queued resize event");

    press(&fixture, &tab, " ", "Space", 0).await;
    settle_expression(&fixture, &tab, &state, |state| {
        state["open"] == true && state["visible"] == true && state["animations"] == 2
    })
    .await;
    resize_viewport(&fixture, &tab, 300).await;
    let fitted = settle_expression(&fixture, &tab, &scoped(HORIZONTAL_FIT), |state| {
        state["animations"] == 0 && state["overflow"] == false
    })
    .await;
    assert_eq!(fitted["viewport"], 300 - inset, "{fitted}");
    settle_expression(&fixture, &tab, &state, |state| state["open"] == false).await;
    fixture.runtime.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn a_resize_event_queued_before_opening_keeps_the_picker_measured_after_it() {
    LocalSet::new().run_until(check_queued_resize(false)).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_responsive_frame_resize_queued_before_opening_keeps_the_picker() {
    LocalSet::new().run_until(check_queued_resize(true)).await;
}

const VIDEO_SELECT_PAGE: &str = "<!doctype html><html><head><title>Video</title><style>
body { margin: 8px; background: rgb(32, 48, 64); }
select { display: block; width: 300px; height: 32px; }
option[value=\"beta\"] { background: rgb(0, 200, 0); }
video, canvas { position: fixed; right: 0; bottom: 0; width: 64px; height: 48px; }
</style></head><body><select id=\"wide\"><option value=\"alpha\">Alpha</option><option value=\"beta\">Beta</option></select>
<canvas id=\"source\" width=\"64\" height=\"48\"></canvas><video id=\"clip\" muted playsinline></video>
<script>
window.log = [];
const clip = document.getElementById('clip');
clip.addEventListener('resize', (event) => log.push(`resize:${event.isTrusted}:${clip.videoWidth}`));
function startVideo() {
  const source = document.getElementById('source');
  const context = source.getContext('2d');
  setInterval(() => {
    context.fillStyle = `rgb(${Math.floor(Math.random() * 255)}, 0, 0)`;
    context.fillRect(0, 0, source.width, source.height);
  }, 30);
  clip.srcObject = source.captureStream(30);
  clip.play();
  setTimeout(() => {
    source.width = 128;
    source.height = 96;
  }, 300);
  return true;
}
</script></body></html>";

#[tokio::test(flavor = "current_thread")]
async fn trusted_video_resize_events_keep_an_open_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_: &str| html(VIDEO_SELECT_PAGE))).await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Video" && !current.loading)
            })
            .await;
            click(&fixture, &tab, 150.0, 24.0).await;
            let open = |state: &Value| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            };
            settle(&fixture, &tab, "wide", open).await;
            inspect(&fixture, &tab, "startVideo()").await;
            let resized = settle(&fixture, &tab, "wide", |state| {
                count(state, "resize:true:128") >= 1
            })
            .await;
            assert!(
                open(&resized),
                "a video resize released the picker: {resized}"
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
            let later = inspect(&fixture, &tab, &probe("wide")).await;
            assert!(open(&later), "a video resize released the picker: {later}");
            assert!(count(&later, "resize:true:64") >= 1, "{later}");
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shadow_root_select_that_refocuses_itself_is_released_despite_stopped_focus_events() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowRefocus");
            let baseline =
                settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false).await;
            inspect(
                &fixture,
                &tab,
                "(() => { const root = document.getElementById('host').shadowRoot; for (const type of ['focus', 'focusin']) root.addEventListener(type, (event) => event.stopPropagation(), true); return true; })()",
            )
            .await;
            click(&fixture, &tab, 680.0, 696.0).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                count(state, "mouseup") == 1 && restored(state, &baseline)
            })
            .await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn expect_picker_installation(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    session: &str,
    frames: &[&str],
) {
    for frame in frames {
        let unique = loop {
            let message = read_message(reader).await;
            assert!(message["params"].get("contextId").is_none(), "{message}");
            assert!(
                !is_picker_registration(&message),
                "a registration: {message}"
            );
            assert!(
                !is_picker_evaluation(&message),
                "an evaluation before its world: {message}"
            );
            if message["method"] == "Page.createIsolatedWorld" {
                assert_eq!(message["sessionId"], session);
                assert_eq!(message["params"]["worldName"], "garcon");
                assert_eq!(message["params"]["frameId"], *frame);
                break answer_world(writer, &message).await;
            }
            if message.get("id").is_some() {
                reply(writer, json!({"id":message["id"],"result":{}})).await;
            }
        };
        loop {
            let message = read_message(reader).await;
            assert!(message["params"].get("contextId").is_none(), "{message}");
            assert!(
                !is_picker_registration(&message),
                "a registration: {message}"
            );
            if is_picker_evaluation(&message) {
                assert_eq!(message["sessionId"], session);
                assert_eq!(message["params"]["uniqueContextId"], unique);
                reply(
                    writer,
                    json!({"id":message["id"],"result":{"result":{"type":"undefined"}}}),
                )
                .await;
                break;
            }
            if message.get("id").is_some() {
                reply(writer, json!({"id":message["id"],"result":{}})).await;
            }
        }
    }
}

fn is_picker_evaluation(message: &Value) -> bool {
    message["method"] == "Runtime.evaluate"
        && message["params"]["expression"]
            .as_str()
            .is_some_and(|source| source.contains("garconSelectPicker"))
}

async fn answer_world(writer: &mut tokio::io::DuplexStream, message: &Value) -> String {
    let session = message["sessionId"].as_str().unwrap_or_default();
    let frame = message["params"]["frameId"].as_str().expect("frame");
    let unique = format!("{session}-{frame}-{}", message["id"]);
    write_batch(writer, vec![
        json!({"sessionId":session,"method":"Runtime.executionContextCreated","params":{"context":{"id":7,"uniqueId":unique,"name":"garcon","origin":"","auxData":{"frameId":frame,"isDefault":false,"type":"isolated"}}}}),
        json!({"id":message["id"],"result":{"executionContextId":7}}),
    ])
    .await;
    unique
}

#[tokio::test(flavor = "current_thread")]
async fn every_committed_frame_document_gets_the_picker() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            reply(&mut writer, json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"target","url":"http://127.0.0.1/child"}}})).await;
            expect_picker_installation(&mut reader, &mut writer, "session", &["child"]).await;
            reply(&mut writer, json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"target","url":"http://127.0.0.1/replacement"}}})).await;
            expect_picker_installation(&mut reader, &mut writer, "session", &["child"]).await;

            attach_frame(&mut writer, "frame").await;
            loop {
                let message = read_message(&mut reader).await;
                if message["method"] == "Page.getFrameTree" {
                    reply(&mut writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
                    break;
                }
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            }
            reply(&mut writer, json!({"sessionId":"frame","method":"Page.frameNavigated","params":{"frame":{"id":"grandchild","parentId":"frame","url":"http://localhost/inner"}}})).await;
            expect_picker_installation(&mut reader, &mut writer, "frame", &["grandchild"]).await;
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_select_in_nested_shadow_roots_paints_when_the_outer_root_stops_focus_events() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            for stopper in [
                "(() => { const root = document.getElementById('nest').shadowRoot; for (const type of ['focus', 'focusin', 'focusout']) root.addEventListener(type, (event) => event.stopPropagation(), true); return true; })()",
                "(() => { const root = document.getElementById('nest').shadowRoot; for (const type of ['focus', 'focusin', 'DOMFocusIn']) root.addEventListener(type, (event) => event.stopImmediatePropagation(), true); return true; })()",
            ] {
                let tab = open_selects(&fixture).await;
                let nested = probe_in(
                    "document.getElementById('nest').shadowRoot.getElementById('component').shadowRoot",
                    "nested",
                );
                let baseline =
                    settle_expression(&fixture, &tab, &nested, |state| state["open"] == false)
                        .await;
                inspect(&fixture, &tab, stopper).await;
                watch_frames(&fixture, &tab).await;
                painted(&fixture, &tab, |run| run == 0).await;
                click(&fixture, &tab, 660.0, 352.0).await;
                settle_expression(
                    &fixture,
                    &tab,
                    "document.getElementById('nest').shadowRoot.activeElement?.id ?? null",
                    |focused| focused == "outerInput",
                )
                .await;
                click(&fixture, &tab, 680.0, 396.0).await;
                let opened = settle_expression(&fixture, &tab, &nested, |state| {
                    state["open"] == true && state["visible"] == true && state["animations"] == 2
                })
                .await;
                painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
                let (x, y) = (
                    opened["x"].as_f64().expect("x"),
                    opened["y"].as_f64().expect("y"),
                );
                click(&fixture, &tab, x, y).await;
                settle_expression(&fixture, &tab, &nested, |state| {
                    state["value"] == "beta" && restored(state, &baseline)
                })
                .await;
                painted(&fixture, &tab, |run| run == 0).await;
            }
            fixture.runtime.shutdown();
        })
        .await;
}

fn frame_commits(session: &str, frames: impl Iterator<Item = String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for frame in frames {
        let message = json!({"sessionId":session,"method":"Page.frameNavigated","params":{"frame":{"id":frame,"parentId":"target","url":"http://127.0.0.1/child"}}});
        bytes.extend(serde_json::to_vec(&message).expect("message"));
        bytes.push(0);
    }
    bytes
}

#[tokio::test(flavor = "current_thread")]
async fn bursts_of_frame_commits_initialize_each_frame_once() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            writer
                .write_all(&frame_commits(
                    "session",
                    (0..20).map(|index| format!("first-{index}")),
                ))
                .await
                .expect("write");
            let mut created = std::collections::HashSet::new();
            let mut evaluated = std::collections::HashSet::new();
            let mut worlds = std::collections::HashMap::new();
            let mut second = false;
            while evaluated.len() < 40 {
                let message = read_message(&mut reader).await;
                assert!(message["params"].get("contextId").is_none(), "{message}");
                assert!(
                    !is_picker_registration(&message),
                    "a registration: {message}"
                );
                if message["method"] == "Page.createIsolatedWorld" {
                    let frame = message["params"]["frameId"]
                        .as_str()
                        .expect("frame")
                        .to_owned();
                    assert!(
                        created.insert(frame.clone()),
                        "a frame initialized twice: {message}"
                    );
                    if !second {
                        second = true;
                        writer
                            .write_all(&frame_commits(
                                "session",
                                (0..20).map(|index| format!("second-{index}")),
                            ))
                            .await
                            .expect("write");
                    }
                    let unique = answer_world(&mut writer, &message).await;
                    worlds.insert(unique, frame);
                } else if is_picker_evaluation(&message) {
                    let unique = message["params"]["uniqueContextId"]
                        .as_str()
                        .expect("context");
                    let frame = worlds.get(unique).expect("a created world").clone();
                    assert!(
                        evaluated.insert(frame),
                        "a frame evaluated twice: {message}"
                    );
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            assert_eq!(created, evaluated);
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "an extra pass: {message}");
                assert_ne!(message["method"], "Page.createIsolatedWorld", "{message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shadow_root_stopping_focus_events_immediately_still_paints_and_releases() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let stopper = "(() => { const root = document.getElementById('host').shadowRoot; for (const type of ['focus', 'focusin', 'blur', 'focusout']) root.addEventListener(type, (event) => event.stopImmediatePropagation(), true); return true; })()";
            let tab = open_selects(&fixture).await;
            let shadowed = probe_in("document.getElementById('host').shadowRoot", "shadowed");
            let baseline =
                settle_expression(&fixture, &tab, &shadowed, |state| state["open"] == false).await;
            inspect(&fixture, &tab, stopper).await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 300.0, 692.0).await;
            settle_expression(
                &fixture,
                &tab,
                "document.getElementById('host').shadowRoot.activeElement?.id ?? null",
                |focused| focused == "shadowInput",
            )
            .await;
            click(&fixture, &tab, 120.0, 696.0).await;
            let opened = settle_expression(&fixture, &tab, &shadowed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &shadowed, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;

            let tab = open_selects(&fixture).await;
            let refocusing = probe_in("document.getElementById('host').shadowRoot", "shadowRefocus");
            let baseline =
                settle_expression(&fixture, &tab, &refocusing, |state| state["open"] == false)
                    .await;
            inspect(&fixture, &tab, stopper).await;
            click(&fixture, &tab, 680.0, 696.0).await;
            settle_expression(&fixture, &tab, &refocusing, |state| {
                count(state, "mouseup") == 1 && restored(state, &baseline)
            })
            .await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle_expression(&fixture, &tab, &refocusing, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            settle_expression(&fixture, &tab, &refocusing, |state| {
                state["value"] == "beta" && restored(state, &baseline)
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_detached_session_stops_its_initialization_pass() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            writer
                .write_all(&frame_commits("session", ["a", "b", "c"].map(str::to_owned).into_iter()))
                .await
                .expect("write");
            let world = read_until(&mut reader, &mut writer, "Page.createIsolatedWorld").await;
            reply(&mut writer, json!({"method":"Target.detachedFromTarget","params":{"sessionId":"session","targetId":"target"}})).await;
            eventually(async || tab.is_closed().then_some(())).await;
            reply(&mut writer, json!({"id":world["id"],"result":{"executionContextId":7}})).await;
            let opening = runtime.clone();
            let _barrier = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            loop {
                let message = read_message(&mut reader).await;
                let initializing = message["method"] == "Page.createIsolatedWorld"
                    || is_picker_evaluation(&message);
                assert!(!(initializing && message["sessionId"] == "session"), "{message}");
                if message["method"] == "Target.createTarget" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn popup_initialization_and_frame_commits_run_one_evaluation_at_a_time() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"popup","openerId":"target"}}})).await;
            let mut resumed = false;
            let held = loop {
                let message = read_message(&mut reader).await;
                if message["method"] == "Runtime.runIfWaitingForDebugger" && message["sessionId"] == "new" {
                    resumed = true;
                    continue;
                }
                if resumed && message["sessionId"] == "new" && is_picker_evaluation(&message) {
                    break message;
                }
                if message["method"] == "Page.createIsolatedWorld" {
                    answer_world(&mut writer, &message).await;
                } else if message["method"] == "Page.addScriptToEvaluateOnNewDocument" {
                    reply(&mut writer, json!({"id":message["id"],"result":{"identifier":"script"}})).await;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            };
            reply(&mut writer, json!({"sessionId":"new","method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"popup","loaderId":"child","url":"http://127.0.0.1/child"}}})).await;
            settle_tasks().await;
            while let Ok(message) =
                tokio::time::timeout(Duration::from_millis(300), read_message(&mut reader)).await
            {
                assert!(
                    !is_picker_evaluation(&message),
                    "a second evaluation while the first is outstanding: {message}"
                );
                assert!(
                    message["params"]["frameId"] != "child",
                    "the child initialized while the first evaluation is outstanding: {message}"
                );
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            reply(&mut writer, json!({"id":held["id"],"result":{}})).await;
            let child = loop {
                let message = read_message(&mut reader).await;
                if message["method"] == "Page.createIsolatedWorld" {
                    assert_eq!(message["params"]["frameId"], "child", "{message}");
                    answer_world(&mut writer, &message).await;
                } else if is_picker_evaluation(&message) {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    break message;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            };
            assert_ne!(child["params"]["uniqueContextId"], held["params"]["uniqueContextId"]);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_an_open_during_setup_forgets_the_unanswered_call() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let signal = tokio_util::sync::CancellationToken::new();
            let options = garcon_interface::browser::BrowserCall::Executor(
                garcon_interface::resources::ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                },
            );
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        Some(options),
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
            reply(&mut writer, json!({"id":create["id"],"result":{"targetId":"opened"}})).await;
            let viewport = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Emulation.setDeviceMetricsOverride"
            })
            .await;
            signal.cancel();
            let result = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("the open settles without commands to the crashed page");
            assert!(result.expect("join").is_err());
            let mut messages = forward(reader);
            let responder = tokio::task::spawn_local(async move {
                while let Some(message) = messages.recv().await {
                    if message.get("id").is_some() && message["id"] != viewport["id"] {
                        reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    }
                }
            });
            eventually(async || (testing::pending_calls(&connection) == 0).then_some(())).await;
            responder.abort();
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_detached_in_its_attach_batch_receives_no_setup_command() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let mut bytes = Vec::new();
            for message in [
                json!({"method":"Target.attachedToTarget","sessionId":"session","params":{"sessionId":"brief","targetInfo":{"type":"iframe","targetId":"brief"}}}),
                json!({"method":"Target.detachedFromTarget","sessionId":"session","params":{"sessionId":"brief"}}),
            ] {
                bytes.extend(serde_json::to_vec(&message).expect("message"));
                bytes.push(0);
            }
            writer.write_all(&bytes).await.expect("write");
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert_ne!(message["sessionId"], "brief", "a command to the detached frame: {message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

async fn write_batch(writer: &mut tokio::io::DuplexStream, messages: Vec<Value>) {
    let mut bytes = Vec::new();
    for message in messages {
        bytes.extend(serde_json::to_vec(&message).expect("message"));
        bytes.push(0);
    }
    writer.write_all(&bytes).await.expect("write");
}

#[tokio::test(flavor = "current_thread")]
async fn a_popup_detached_in_its_attach_batch_receives_no_setup_command() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            write_batch(&mut writer, vec![
                json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"popup","openerId":"target"}}}),
                json!({"method":"Target.detachedFromTarget","params":{"sessionId":"new","targetId":"popup"}}),
            ])
            .await;
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert_ne!(message["sessionId"], "new", "a command to the detached popup: {message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            assert!(runtime.tabs().iter().all(|tab| tab.target_id != "popup"));
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_detached_with_its_viewport_reply_registers_no_picker() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let opening = runtime.clone();
            let mut pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            reply(&mut writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}})).await;
            reply(&mut writer, json!({"id":create["id"],"result":{"targetId":"opened"}})).await;
            let metrics = loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_registration(&message), "registration before the viewport: {message}");
                if message["sessionId"] == "new" && message["method"] == "Emulation.setDeviceMetricsOverride" {
                    break message;
                }
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            };
            write_batch(&mut writer, vec![
                json!({"method":"Target.detachedFromTarget","params":{"sessionId":"new","targetId":"opened"}}),
                json!({"id":metrics["id"],"result":{}}),
            ])
            .await;
            let mut messages = forward(reader);
            let result = bounded(async {
                loop {
                    tokio::select! {
                        result = &mut pending => break result,
                        Some(message) = messages.recv() => {
                            assert_ne!(message["sessionId"], "new", "a command to the detached page: {message}");
                            if message.get("id").is_some() {
                                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                            }
                        }
                    }
                }
            })
            .await;
            assert!(result.expect("join").is_err());
            attach_frame(&mut writer, "barrier").await;
            await_barrier(&mut messages, &mut writer, |message| {
                assert_ne!(message["sessionId"], "new", "a command to the detached page: {message}");
            })
            .await;
            assert!(runtime.tabs().iter().all(|tab| tab.target_id != "opened"));
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_activated_select_moved_into_a_same_origin_frame_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_framed_selects(&fixture).await;
            settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            inspect(
                &fixture,
                &tab,
                "(() => { const child = document.getElementById('child').contentDocument; child.getElementById('choice').remove(); child.body.append(document.getElementById('choice')); return true; })()",
            )
            .await;

            click(&fixture, &tab, 420.0, 116.0).await;
            let opened = settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x") + 300.0,
                opened["y"].as_f64().expect("y") + 60.0,
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;

            press(&fixture, &tab, " ", "Space", 0).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            press(&fixture, &tab, "ArrowUp", "ArrowUp", 0).await;
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            let chosen = settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "alpha" && state["open"] == false && state["animations"] == 0
            })
            .await;
            assert_eq!(chosen["appearance"], "auto");
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hiding_an_open_author_base_select_control_releases_the_effects_for_good() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            click(&fixture, &tab, 320.0, 516.0).await;
            settle(&fixture, &tab, "baseControl", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            inspect(
                &fixture,
                &tab,
                "document.getElementById('baseControl').style.display = 'none'",
            )
            .await;
            settle(&fixture, &tab, "baseControl", |state| {
                state["animations"] == 0
            })
            .await;
            inspect(
                &fixture,
                &tab,
                "document.getElementById('baseControl').style.display = ''",
            )
            .await;
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let state = inspect(&fixture, &tab, &probe("baseControl")).await;
                assert_eq!(state["animations"], 0, "{state}");
                assert_eq!(state["appearance"], "base-select", "{state}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_select_moved_into_a_frame_by_its_change_handler_reopens_at_once() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_framed_selects(&fixture).await;
            settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            inspect(
                &fixture,
                &tab,
                "(() => { const select = document.getElementById('choice'); select.addEventListener('change', () => { const child = document.getElementById('child').contentDocument; child.getElementById('choice').remove(); child.body.append(select); select.focus(); }); select.focus(); return true; })()",
            )
            .await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            press(&fixture, &tab, "ArrowDown", "ArrowDown", 0).await;
            let boundary = latest_frame_seq(&fixture, &tab).unwrap_or_default();
            press(&fixture, &tab, "Enter", "Enter", 0).await;
            press(&fixture, &tab, " ", "Space", 0).await;
            let opened = settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "beta"
                    && state["open"] == true
                    && state["visible"] == true
                    && state["animations"] == 2
            })
            .await;
            assert_eq!(count(&opened, "change:choice:true:beta"), 0);
            let point = (
                opened["x"].as_f64().expect("x") + 300.0,
                opened["y"].as_f64().expect("y") + 60.0,
            );
            eventually(async || green_at(&fixture, &tab, point, boundary).await.filter(|green| *green)).await;
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let state = inspect(&fixture, &tab, &framed).await;
                assert!(
                    state["open"] == true && state["animations"] == 2,
                    "{state}"
                );
            }
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn removing_and_restoring_the_body_while_open_releases_the_effects() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            let kept = inspect(
                &fixture,
                &tab,
                "(() => { window.keptSelect = document.getElementById('choice'); window.keptAnimations = document.getAnimations(); window.keptBody = document.body; keptBody.remove(); return keptAnimations.length; })()",
            )
            .await;
            assert_eq!(kept, json!(2));
            tokio::time::sleep(Duration::from_millis(600)).await;
            inspect(&fixture, &tab, "document.documentElement.append(keptBody)").await;
            let states = settle_expression(
                &fixture,
                &tab,
                "keptAnimations.map((animation) => animation.playState)",
                |states| states == &json!(["idle", "idle"]),
            )
            .await;
            assert_eq!(states, json!(["idle", "idle"]));
            let state = settle(&fixture, &tab, "choice", |state| state["open"] == false).await;
            assert_eq!(state["appearance"], "auto");
            assert_eq!(state["animations"], 0);
            fixture.runtime.shutdown();
        })
        .await;
}

fn frame_detachments(session: &str, frames: impl Iterator<Item = String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for frame in frames {
        let message = json!({"sessionId":session,"method":"Page.frameDetached","params":{"frameId":frame,"reason":"remove"}});
        bytes.extend(serde_json::to_vec(&message).expect("message"));
        bytes.push(0);
    }
    bytes
}

async fn check_detached_frames(session: &str) {
    let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
    let (connection, mut reader, mut writer) = testing::connected();
    super::super::runtime::testing::install_browser(&runtime, connection, "target", "session");
    if session != "session" {
        attach_frame(&mut writer, session).await;
        loop {
            let message = read_message(&mut reader).await;
            if message["method"] == "Runtime.runIfWaitingForDebugger" {
                break;
            }
            if message["method"] == "Page.getFrameTree" {
                reply(&mut writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":session,"url":"http://localhost/"}}}})).await;
            } else if message.get("id").is_some() {
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            }
        }
    }
    writer
        .write_all(&frame_commits(
            session,
            ["kept", "batched"].into_iter().map(String::from),
        ))
        .await
        .expect("write");
    let churn = || (0..100).map(|index| format!("churn-{index}"));
    let mut held = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let message = read_message(&mut reader).await;
            if message["method"] == "Page.createIsolatedWorld" {
                let frame = message["params"]["frameId"].as_str().expect("frame");
                assert_eq!(frame, "kept", "a world for a detached frame: {message}");
                writer
                    .write_all(&frame_detachments(
                        session,
                        std::iter::once("batched".to_owned()),
                    ))
                    .await
                    .expect("write");
                answer_world(&mut writer, &message).await;
            } else if is_picker_evaluation(&message) {
                assert!(!held, "a second evaluation: {message}");
                held = true;
                writer
                    .write_all(&frame_commits(session, churn()))
                    .await
                    .expect("write");
                writer
                    .write_all(&frame_detachments(session, churn()))
                    .await
                    .expect("write");
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                return;
            } else if message.get("id").is_some() {
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            }
        }
    })
    .await
    .expect("the kept frame is initialized");
    for (frame, created) in [("lonely", true), ("rejected", false)] {
        writer
            .write_all(&frame_commits(session, std::iter::once(frame.to_owned())))
            .await
            .expect("write");
        let creation = loop {
            let message = read_message(&mut reader).await;
            assert!(
                !is_picker_evaluation(&message),
                "an evaluation before the world: {message}"
            );
            if message["method"] == "Page.createIsolatedWorld" {
                assert_eq!(message["params"]["frameId"], frame, "{message}");
                break message;
            }
            if message.get("id").is_some() {
                reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
            }
        };
        let detached = json!({"sessionId":session,"method":"Page.frameDetached","params":{"frameId":frame,"reason":"remove"}});
        let batch = if created {
            vec![
                json!({"sessionId":session,"method":"Runtime.executionContextCreated","params":{"context":{"id":9,"uniqueId":format!("{frame}-world"),"name":"garcon","origin":"","auxData":{"frameId":frame,"isDefault":false,"type":"isolated"}}}}),
                detached,
                json!({"id":creation["id"],"result":{"executionContextId":9}}),
            ]
        } else {
            vec![
                detached,
                json!({"id":creation["id"],"error":{"code":-32000,"message":"No frame for given id found"}}),
            ]
        };
        write_batch(&mut writer, batch).await;
    }

    attach_frame(&mut writer, "barrier").await;
    loop {
        let message = read_message(&mut reader).await;
        assert_ne!(message["method"], "Page.createIsolatedWorld", "{message}");
        assert!(!is_picker_evaluation(&message), "an extra pass: {message}");
        if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
            break;
        }
        if message.get("id").is_some() {
            reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
    runtime.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn page_frames_detached_before_initialization_receive_no_world() {
    LocalSet::new()
        .run_until(check_detached_frames("session"))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_frames_detached_before_initialization_receive_no_world() {
    LocalSet::new()
        .run_until(check_detached_frames("frame"))
        .await;
}

fn crash_batch(session: &str, target: &str, opener: Option<&str>) -> Vec<Value> {
    let mut info = json!({"type":"page","targetId":target});
    if let Some(opener) = opener {
        info["openerId"] = json!(opener);
    }
    vec![
        json!({"method":"Target.attachedToTarget","params":{"sessionId":session,"targetInfo":info}}),
        json!({"method":"Fetch.requestPaused","sessionId":session,"params":{"requestId":"paused","frameId":target,"resourceType":"Document","request":{"url":"http://localhost/","method":"GET"}}}),
        json!({"method":"Inspector.targetCrashed","sessionId":session,"params":{}}),
        json!({"method":"Target.targetCrashed","params":{"targetId":target,"status":"crashed","errorCode":139}}),
    ]
}

async fn expect_untouched_until_barrier(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    session: &str,
) {
    attach_frame(writer, "barrier").await;
    loop {
        let message = read_message(reader).await;
        assert_ne!(
            message["sessionId"], session,
            "a command to the crashed page: {message}"
        );
        if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
            break;
        }
        if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_popup_crashed_in_its_attach_batch_receives_no_setup_command() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            write_batch(&mut writer, crash_batch("new", "popup", Some("target"))).await;
            expect_untouched_until_barrier(&mut reader, &mut writer, "new").await;
            assert!(runtime.tabs().iter().all(|tab| tab.target_id != "popup"));
            assert_eq!(
                super::super::runtime::testing::buffered_pause_sessions(&runtime),
                0
            );
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_crashed_in_its_attach_batch_fails_the_open() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            let create = read_until(&mut reader, &mut writer, "Target.createTarget").await;
            let mut batch = crash_batch("new", "opened", None);
            batch.push(json!({"id":create["id"],"result":{"targetId":"opened"}}));
            write_batch(&mut writer, batch).await;
            assert!(pending.await.expect("join").is_err());
            expect_untouched_until_barrier(&mut reader, &mut writer, "new").await;
            assert!(runtime.tabs().iter().all(|tab| tab.target_id != "opened"));
            assert_eq!(
                super::super::runtime::testing::buffered_pause_sessions(&runtime),
                0
            );
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shadow_blur_that_stops_and_redirects_focus_still_paints_the_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let root = "document.getElementById('redirecting').shadowRoot";
            let guarded = probe_in(root, "guarded");
            inspect(
                &fixture,
                &tab,
                &format!("{root}.getElementById('first').focus()"),
            )
            .await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 880.0, 416.0).await;
            let opened = settle_expression(&fixture, &tab, &guarded, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &guarded, |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            inspect(
                &fixture,
                &tab,
                &format!("{root}.getElementById('first').focus()"),
            )
            .await;
            click(&fixture, &tab, 880.0, 376.0).await;
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let effects = inspect(
                    &fixture,
                    &tab,
                    &format!("document.getAnimations().length + {root}.getAnimations().length"),
                )
                .await;
                assert_eq!(effects, json!(0));
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_select_adopted_from_a_removed_frame_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let (tab, framed) = open_framed_selects(&fixture).await;
            settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            click(&fixture, &tab, 420.0, 116.0).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;
            inspect(
                &fixture,
                &tab,
                "(() => { const frame = document.getElementById('child'); const select = frame.contentDocument.getElementById('choice'); document.getElementById('choice').remove(); document.body.append(select); frame.remove(); return true; })()",
            )
            .await;
            watch_frames(&fixture, &tab).await;
            let chosen = choose_visible_beta(&fixture, &tab, "choice", 120.0, 56.0).await;
            assert_eq!(chosen["appearance"], "auto");
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_cancelled_press_that_blurs_the_focused_field_prepares_nothing() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(
                &fixture,
                &tab,
                "(() => { document.addEventListener('mousedown', (event) => { if (event.target.id !== 'choice') return; event.preventDefault(); document.getElementById('next').blur(); }, true); document.getElementById('next').focus(); return true; })()",
            )
            .await;
            click(&fixture, &tab, 120.0, 56.0).await;
            let pressed = settle(&fixture, &tab, "choice", |state| count(state, "mouseup") == 1).await;
            assert_eq!(
                last_activation(&pressed, "mousedown:choice:"),
                "mousedown:choice:auto:0"
            );
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let state = inspect(&fixture, &tab, &probe("choice")).await;
                assert!(
                    state["open"] == false && state["animations"] == 0 && state["appearance"] == "auto",
                    "{state}"
                );
            }
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_connection_lost_before_attachment_leaves_no_buffered_pauses() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let opening = runtime.clone();
            let pending = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            read_until(&mut reader, &mut writer, "Target.createTarget").await;
            write_batch(&mut writer, vec![
                json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}}),
                json!({"method":"Fetch.requestPaused","sessionId":"new","params":{"requestId":"paused","frameId":"opened","resourceType":"Document","request":{"url":"http://localhost/","method":"GET"}}}),
            ])
            .await;
            eventually(async || {
                (super::super::runtime::testing::buffered_pause_sessions(&runtime) == 1)
                    .then_some(())
            })
            .await;
            drop(writer);
            let result = tokio::time::timeout(Duration::from_secs(5), pending)
                .await
                .expect("the open settles");
            assert!(result.expect("join").is_err());
            eventually(async || runtime.browser().is_none().then_some(())).await;
            assert_eq!(
                super::super::runtime::testing::buffered_pause_sessions(&runtime),
                0
            );
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_late_frame_pause_during_tab_teardown_is_not_buffered() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            attach_frame(&mut writer, "frame").await;
            loop {
                let message = read_message(&mut reader).await;
                if is_picker_registration(&message) {
                    break;
                }
                if message["method"] == "Page.getFrameTree" {
                    reply(&mut writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
                } else {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            write_batch(&mut writer, vec![
                json!({"method":"Target.detachedFromTarget","params":{"sessionId":"session","targetId":"target"}}),
                json!({"method":"Fetch.requestPaused","sessionId":"frame","params":{"requestId":"late","frameId":"frame","resourceType":"Document","request":{"url":"http://localhost/","method":"GET"}}}),
                json!({"method":"Target.detachedFromTarget","sessionId":"session","params":{"sessionId":"frame"}}),
            ])
            .await;
            eventually(async || tab.is_closed().then_some(())).await;
            let opening = runtime.clone();
            let _barrier = tokio::task::spawn_local(async move {
                opening
                    .open(
                        BrowserOpenRequest {
                            actor: BrowserActor::User,
                            url: None,
                            viewport: None,
                        },
                        None,
                    )
                    .await
            });
            loop {
                let message = read_message(&mut reader).await;
                assert_not_resumed(&message, "frame");
                if message["method"] == "Target.createTarget" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            assert_eq!(
                super::super::runtime::testing::buffered_pause_sessions(&runtime),
                0
            );
            runtime.shutdown();
        })
        .await;
}

async fn check_collapsed_frame(dimension: &str) {
    let Some(fixture) = start_fixture().await else {
        return;
    };
    let (tab, framed) = open_framed_selects(&fixture).await;
    settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
    click(&fixture, &tab, 420.0, 116.0).await;
    settle_expression(&fixture, &tab, &framed, |state| {
        state["open"] == true && state["visible"] == true && state["animations"] == 2
    })
    .await;
    let frame = "document.getElementById('child').style";
    let original = inspect(&fixture, &tab, &format!("{frame}.{dimension}")).await;
    inspect(&fixture, &tab, &format!("{frame}.{dimension} = '0px'")).await;
    settle_expression(&fixture, &tab, &framed, |state| state["animations"] == 0).await;
    inspect(&fixture, &tab, &format!("{frame}.{dimension} = {original}")).await;
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let state = inspect(&fixture, &tab, &framed).await;
        assert!(
            state["animations"] == 0 && state["appearance"] == "auto" && state["visible"] == false,
            "{dimension}: {state}"
        );
    }
    fixture.runtime.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn collapsing_the_embedding_frame_height_releases_the_picker() {
    LocalSet::new()
        .run_until(check_collapsed_frame("height"))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn collapsing_the_embedding_frame_width_releases_the_picker() {
    LocalSet::new()
        .run_until(check_collapsed_frame("width"))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_adopted_popup_reports_each_title_change_once() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|path: &str| match path {
                "/titled" => html("<title>Titled</title><body>Popup</body>"),
                _ => html(
                    "<title>Opener</title><button style=\"position: fixed; left: 0; top: 0; width: 200px; height: 100px\" onclick=\"window.open(location.origin.replace('localhost', '127.0.0.1') + '/titled')\">Open</button>",
                ),
            }))
            .await;
            let cross_site = origin.replace("127.0.0.1", "localhost");
            let opener = open_as(&fixture, BrowserActor::User, &format!("{cross_site}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &opener.tab_id)
                    .await
                    .filter(|current| current.title == "Opener" && !current.loading)
            })
            .await;
            click(&fixture, &opener, 100.0, 50.0).await;
            let popup = eventually(async || {
                fixture
                    .runtime
                    .list(None)
                    .await
                    .expect("list")
                    .tabs
                    .into_iter()
                    .find(|tab| tab.tab_id != opener.tab_id && tab.title == "Titled" && !tab.loading)
            })
            .await;
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let live = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|candidate| candidate.id == popup.tab_id)
                .expect("popup");
            let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
            let world = connection
                .call(
                    Some(&live.session_id),
                    "Page.createIsolatedWorld",
                    json!({"frameId": live.target_id, "worldName": "garcon"}),
                )
                .await
                .expect("garcon world");
            let in_world = async |expression: &str| {
                connection
                    .call(
                        Some(&live.session_id),
                        "Runtime.evaluate",
                        json!({"expression": expression, "contextId": world["executionContextId"], "returnByValue": true}),
                    )
                    .await
                    .expect("evaluate")["result"]["value"]
                    .clone()
            };
            let wrapped = in_world(
                "(() => { const binding = globalThis.garconTitleChanged; globalThis.titleReports = []; globalThis.garconTitleChanged = (title) => { titleReports.push(title); binding(title); }; return typeof binding; })()",
            )
            .await;
            assert_eq!(wrapped, json!("function"));
            inspect_session(&fixture, &live.session_id, "document.title = 'Changed'").await;
            eventually(async || {
                current_tab(&fixture.runtime, &popup.tab_id)
                    .await
                    .filter(|current| current.title == "Changed")
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(in_world("titleReports").await, json!(["Changed"]));
            inspect_session(
                &fixture,
                &live.session_id,
                "document.open(); document.write('<title>Rewritten</title>'); document.close()",
            )
            .await;
            eventually(async || {
                current_tab(&fixture.runtime, &popup.tab_id)
                    .await
                    .filter(|current| current.title == "Rewritten")
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                in_world("titleReports").await,
                json!(["Changed", "Rewritten"])
            );
            fixture.runtime.shutdown();
        })
        .await;
}

async fn serve_streaming(head: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::task::spawn_local(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::task::spawn_local(async move {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                if request.split_whitespace().nth(1) != Some("/") {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{head}"
                );
                let _ = socket.write_all(response.as_bytes()).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });
    format!("http://{address}")
}

#[tokio::test(flavor = "current_thread")]
async fn a_loading_document_rewritten_with_document_open_still_reports_titles() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve_streaming(
                "<title>Streaming</title><script>setTimeout(() => { document.open(); document.write('<title>Rewritten</title>'); document.close(); }, 300);</script><p>Partial",
            )
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            settle_expression(&fixture, &tab, "document.title", |title| title == "Rewritten").await;
            inspect(&fixture, &tab, "document.title = 'Changed'").await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Changed")
            })
            .await;
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_replaced_head_keeps_reporting_titles_once() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let live = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|candidate| candidate.id == tab.tab_id)
                .expect("tab");
            let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
            let world = connection
                .call(
                    Some(&live.session_id),
                    "Page.createIsolatedWorld",
                    json!({"frameId": live.target_id, "worldName": "garcon"}),
                )
                .await
                .expect("garcon world");
            let in_world = async |expression: &str| {
                connection
                    .call(
                        Some(&live.session_id),
                        "Runtime.evaluate",
                        json!({"expression": expression, "contextId": world["executionContextId"], "returnByValue": true}),
                    )
                    .await
                    .expect("evaluate")["result"]["value"]
                    .clone()
            };
            let wrapped = in_world(
                "(() => { const binding = globalThis.garconTitleChanged; globalThis.titleReports = []; globalThis.garconTitleChanged = (title) => { titleReports.push(title); binding(title); }; return typeof binding; })()",
            )
            .await;
            assert_eq!(wrapped, json!("function"));
            inspect(
                &fixture,
                &tab,
                "(() => { const head = document.createElement('head'); const title = document.createElement('title'); title.textContent = 'Replaced'; head.append(title); document.head.replaceWith(head); return true; })()",
            )
            .await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Replaced")
            })
            .await;
            inspect(&fixture, &tab, "document.title = 'Changed'").await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Changed")
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                in_world("titleReports").await,
                json!(["Replaced", "Changed"])
            );
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn space_during_closed_typeahead_releases_the_effects_and_keeps_the_select_closed() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(&fixture, &tab, "document.getElementById('cards').focus()").await;
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            press(&fixture, &tab, "b", "KeyB", 0).await;
            press(&fixture, &tab, " ", "Space", 0).await;
            let typed = settle(&fixture, &tab, "cards", |state| {
                count(state, "keyup") == 2
                    && state["value"] == "card"
                    && state["animations"] == 0
                    && state["appearance"] == "auto"
            })
            .await;
            assert_eq!(typed["open"], false);
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let state = inspect(&fixture, &tab, &probe("cards")).await;
                assert!(
                    state["open"] == false
                        && state["animations"] == 0
                        && state["appearance"] == "auto",
                    "{state}"
                );
            }
            tokio::time::sleep(Duration::from_millis(1100)).await;
            press(&fixture, &tab, " ", "Space", 0).await;
            settle(&fixture, &tab, "cards", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "cards", |state| {
                state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn expect_quiet(
    reader: tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    forbidden: impl Fn(&Value) -> bool,
) {
    let mut messages = forward(reader);
    while let Ok(Some(message)) =
        tokio::time::timeout(Duration::from_millis(500), messages.recv()).await
    {
        assert!(!forbidden(&message), "an unexpected command: {message}");
        if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_discards_paused_requests_awaiting_attachment() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            write_batch(&mut writer, vec![
                json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"opened"}}}),
                json!({"method":"Fetch.requestPaused","sessionId":"new","params":{"requestId":"paused","frameId":"opened","resourceType":"Document","request":{"url":"http://localhost/","method":"GET"}}}),
            ])
            .await;
            eventually(async || {
                (super::super::runtime::testing::buffered_pause_sessions(&runtime) == 1)
                    .then_some(())
            })
            .await;
            runtime.shutdown();
            assert_eq!(
                super::super::runtime::testing::buffered_pause_sessions(&runtime),
                0
            );
            expect_quiet(reader, &mut writer, |message| {
                message["sessionId"] == "new"
            })
            .await;
        })
        .await;
}

async fn adopt_popup_until_initialization(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
) -> Vec<Value> {
    reply(writer, json!({"method":"Target.attachedToTarget","params":{"sessionId":"new","targetInfo":{"type":"page","targetId":"popup","openerId":"target"}}})).await;
    let mut resumed = false;
    loop {
        let message = read_message(reader).await;
        if message["sessionId"] == "new" && message["method"] == "Runtime.runIfWaitingForDebugger" {
            resumed = true;
            continue;
        }
        if resumed
            && message["sessionId"] == "new"
            && message["method"] == "Page.createIsolatedWorld"
        {
            let mut held = vec![message];
            while let Ok(message) =
                tokio::time::timeout(Duration::from_millis(300), read_message(reader)).await
            {
                if message["sessionId"] == "new" && message["method"] == "Page.createIsolatedWorld"
                {
                    held.push(message);
                } else if message.get("id").is_some() {
                    reply(writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            return held;
        }
        if message["method"] == "Page.addScriptToEvaluateOnNewDocument" {
            reply(
                writer,
                json!({"id":message["id"],"result":{"identifier":"script"}}),
            )
            .await;
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_during_popup_initialization_registers_nothing() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let worlds = adopt_popup_until_initialization(&mut reader, &mut writer).await;
            runtime.shutdown();
            for world in worlds {
                reply(
                    &mut writer,
                    json!({"id":world["id"],"result":{"executionContextId":7}}),
                )
                .await;
            }
            expect_quiet(reader, &mut writer, |message| message["sessionId"] == "new").await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_during_popup_frame_setup_never_resumes_the_frame() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            adopt_popup_until_initialization(&mut reader, &mut writer).await;
            reply(&mut writer, json!({"method":"Target.attachedToTarget","sessionId":"new","params":{"sessionId":"child","targetInfo":{"type":"iframe","targetId":"child"}}})).await;
            let registration = await_session_registration(&mut reader, &mut writer, "child").await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["sessionId"] == "child" && message["method"] == "Page.getFrameTree"
            })
            .await;
            runtime.shutdown();
            reply(&mut writer, json!({"id":registration["id"],"result":{}})).await;
            reply(&mut writer, json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"child","url":"http://localhost/"}}}})).await;
            expect_quiet(reader, &mut writer, |message| message["sessionId"] == "child").await;
        })
        .await;
}

async fn hold_frame_evaluation(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    session: &str,
    frame: &str,
) -> Value {
    loop {
        let message = read_message(reader).await;
        assert_eq!(message["sessionId"], session, "{message}");
        assert!(
            !is_picker_registration(&message),
            "a registration: {message}"
        );
        if message["method"] == "Page.createIsolatedWorld" {
            assert_eq!(message["params"]["frameId"], frame);
            answer_world(writer, &message).await;
        } else if is_picker_evaluation(&message) {
            return message;
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

async fn finish_frame_setup(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    session: &str,
) {
    let mut order = SetupOrder::new(session);
    loop {
        let message = bounded(read_message(reader)).await;
        order.observe(&message);
        if message["sessionId"] == session && message["method"] == "Runtime.runIfWaitingForDebugger"
        {
            return;
        }
        if message["method"] == "Page.getFrameTree" {
            order.hold_frame_tree(reader, writer).await;
            reply(writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":session,"url":"http://localhost/"}}}})).await;
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

fn frame_crash(session: &str) -> Vec<Value> {
    vec![
        json!({"method":"Inspector.targetCrashed","sessionId":session,"params":{}}),
        json!({"method":"Target.targetCrashed","params":{"targetId":session,"status":"crashed","errorCode":139}}),
    ]
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_crashed_frame_renderer_abandons_its_initialization_until_reloaded() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            attach_frame(&mut writer, "frame").await;
            finish_frame_setup(&mut reader, &mut writer, "frame").await;
            writer
                .write_all(&frame_commits("frame", std::iter::once("frame".to_owned())))
                .await
                .expect("write");
            let held = hold_frame_evaluation(&mut reader, &mut writer, "frame", "frame").await;
            assert_eq!(testing::pending_calls(&connection), 1);
            let mut crash = frame_crash("frame");
            crash.push(json!({"id":held["id"],"error":{"code":-32000,"message":"Target crashed"}}));
            write_batch(&mut writer, crash).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(testing::pending_calls(&connection), 0);
            assert!(tab.document.borrow().picker_installs.is_empty());
            assert!(!tab.document.borrow().isolated_sessions["frame"].ready);

            reply(&mut writer, json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"frame","params":{}})).await;
            finish_frame_setup(&mut reader, &mut writer, "frame").await;
            assert!(tab.document.borrow().isolated_sessions["frame"].ready);
            expect_picker_installation(&mut reader, &mut writer, "frame", &["frame"]).await;
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_frame_crashed_during_its_setup_registration_is_never_resumed() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            attach_frame(&mut writer, "frame").await;
            let registration = await_registration(&mut reader, &mut writer).await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Page.getFrameTree"
            })
            .await;
            let mut crash = frame_crash("frame");
            crash.push(json!({"id":tree["id"],"error":{"code":-32000,"message":"Target crashed"}}));
            write_batch(&mut writer, crash).await;
            tokio::time::sleep(Duration::from_secs(10)).await;
            assert_eq!(testing::pending_calls(&connection), 1);
            assert!(
                tab.document.borrow().isolated_sessions["frame"].registration
                    == super::super::tab::PickerRegistration::Pending
            );
            assert!(!tab.document.borrow().isolated_sessions["frame"].ready);
            reply(
                &mut writer,
                json!({"id":registration["id"],"error":{"code":-32000,"message":"Target crashed"}}),
            )
            .await;
            eventually(async || (testing::pending_calls(&connection) == 0).then_some(())).await;
            assert!(
                tab.document.borrow().isolated_sessions["frame"].registration
                    == super::super::tab::PickerRegistration::Absent
            );
            expect_quiet(reader, &mut writer, |message| {
                message["sessionId"] == "frame"
            })
            .await;
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_crashed_with_its_frame_tree_reply_is_never_resumed() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            attach_frame(&mut writer, "frame").await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Page.getFrameTree"
            })
            .await;
            let mut batch = vec![json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})];
            batch.extend(frame_crash("frame"));
            write_batch(&mut writer, batch).await;
            expect_quiet(reader, &mut writer, |message| message["sessionId"] == "frame").await;
            assert!(!tab.document.borrow().isolated_sessions["frame"].ready);
            assert_eq!(testing::pending_calls(&connection), 0);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_crashed_page_renderer_abandons_its_initialization() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            writer
                .write_all(&frame_commits("session", std::iter::once("child".to_owned())))
                .await
                .expect("write");
            let held = hold_frame_evaluation(&mut reader, &mut writer, "session", "child").await;
            assert_eq!(testing::pending_calls(&connection), 1);
            write_batch(&mut writer, vec![
                json!({"method":"Inspector.targetCrashed","sessionId":"session","params":{}}),
                json!({"method":"Target.targetCrashed","params":{"targetId":"target","status":"crashed","errorCode":139}}),
                json!({"id":held["id"],"error":{"code":-32000,"message":"Target crashed"}}),
            ])
            .await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(testing::pending_calls(&connection), 0);
            assert!(tab.is_closed());
            assert!(tab.document.borrow().picker_installs.is_empty());
            runtime.shutdown();
        })
        .await;
}

async fn bounded<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("the protocol exchange did not progress within 10 s")
}

async fn drive_frame_recovery(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    registrations: &mut usize,
    evaluations: &mut usize,
    awaits_evaluation: bool,
    mut order: SetupOrder,
) {
    let mut resumed = false;
    loop {
        let message = read_message(reader).await;
        order.observe(&message);
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        assert_ne!(
            method, "Page.removeScriptToEvaluateOnNewDocument",
            "{message}"
        );
        if is_picker_registration(&message) {
            *registrations += 1;
            reply(
                writer,
                json!({"id":message["id"],"result":{"identifier":"permanent"}}),
            )
            .await;
        } else if is_picker_evaluation(&message) {
            *evaluations += 1;
            reply(writer, json!({"id":message["id"],"result":{}})).await;
            if awaits_evaluation && resumed {
                return;
            }
        } else if method == "Page.createIsolatedWorld" {
            answer_world(writer, &message).await;
        } else if method == "Page.getFrameTree" {
            order.hold_frame_tree(reader, writer).await;
            reply(writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
        } else if method == "Runtime.runIfWaitingForDebugger" && message["sessionId"] == "frame" {
            resumed = true;
            if !awaits_evaluation {
                return;
            }
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn repeated_frame_renderer_recovery_keeps_one_permanent_registration() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let mut registrations = 0;
            let mut evaluations = 0;
            attach_frame(&mut writer, "frame").await;
            drive_frame_recovery(&mut reader, &mut writer, &mut registrations, &mut evaluations, false, SetupOrder::new("frame"))
                .await;
            for _ in 0..3 {
                let mut batch = frame_crash("frame");
                batch.push(json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"frame","params":{}}));
                write_batch(&mut writer, batch).await;
                drive_frame_recovery(&mut reader, &mut writer, &mut registrations, &mut evaluations, true, SetupOrder::new("frame"))
                    .await;
                assert!(tab.document.borrow().isolated_sessions["frame"].ready);
            }
            assert_eq!(registrations, 1);
            assert_eq!(evaluations, 3);
            runtime.shutdown();
        })
        .await;
}

async fn read_message(reader: &mut tokio::io::DuplexStream) -> Value {
    bounded(super::read_message(reader)).await
}

async fn read_until(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    method: &str,
) -> Value {
    bounded(super::read_until(reader, writer, method)).await
}

async fn await_registration(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
) -> Value {
    await_before_release(reader, writer, is_picker_registration).await
}

async fn await_before_release(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    expected: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let message = read_message(reader).await;
        assert_ne!(
            message["method"], "Runtime.runIfWaitingForDebugger",
            "a debugger release during setup: {message}"
        );
        if expected(&message) {
            return message;
        }
        reply(writer, json!({"id":message["id"],"result":{}})).await;
    }
}

const HELPER_RUNS_PROBE: &str = "(() => {
  let current = document.garconSelectPicker;
  let runs = typeof current === 'function' ? 1 : 0;
  Object.defineProperty(document, 'garconSelectPicker', {
    configurable: true,
    get() {
      runs += 1;
      return current;
    },
    set(value) {
      current = value;
    },
  });
  document.garconHelperRuns = () => runs;
})();";

async fn helper_runs(fixture: &Fixture, session: &str, frame: &str, page: &str) -> Option<i64> {
    let connection = Rc::clone(&fixture.runtime.browser()?.connection);
    let world = connection
        .call(
            Some(session),
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": "garcon"}),
        )
        .await
        .ok()?;
    let reply = connection
        .call(
            Some(session),
            "Runtime.evaluate",
            json!({
                "expression": format!("location.pathname === '/{page}' && typeof document.garconHelperRuns === 'function' ? document.garconHelperRuns() : null"),
                "contextId": world["executionContextId"],
                "returnByValue": true,
            }),
        )
        .await
        .ok()?;
    reply["result"]["value"].as_i64()
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_renderer_recovered_repeatedly_runs_the_helper_as_often_as_before() {
    LocalSet::new()
        .run_until(async {
            let Some((_dir, fixture)) = isolated_fixture().await else {
                return;
            };
            let child = serve(Rc::new(|_: &str| {
                html("<title>Child</title><select><option>Alpha</option></select>")
            }))
            .await
            .replace("127.0.0.1", "localhost");
            let origin = child.clone();
            let parent = serve(Rc::new(move |_: &str| {
                html(&format!(
                    "<title>Parent</title><iframe id=\"child\" src=\"{child}/first\"></iframe>"
                ))
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{parent}/")).await;
            let frame_state = || {
                fixture
                    .runtime
                    .tabs()
                    .into_iter()
                    .find(|candidate| candidate.id == tab.tab_id)
                    .and_then(|live| {
                        live.document.borrow().isolated_sessions.iter().next().map(
                            |(session, frame)| {
                                (
                                    session.clone(),
                                    frame.frame_id.clone(),
                                    frame.ready,
                                    frame.renderer,
                                )
                            },
                        )
                    })
            };
            let (session, frame, _, _) =
                eventually(async || frame_state().filter(|state| state.2)).await;
            let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
            connection
                .call(Some(&session), "Runtime.enable", json!({}))
                .await
                .expect("runtime");
            connection
                .call(
                    Some(&session),
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({"source": HELPER_RUNS_PROBE, "worldName": "garcon"}),
                )
                .await
                .expect("probe");
            let navigate =
                |page: &str| format!("document.getElementById('child').src = '{origin}/{page}'");
            inspect(&fixture, &tab, &navigate("second")).await;
            let baseline = settled_helper_runs(&fixture, &session, &frame, "second").await;
            assert_eq!(baseline, 1, "the helper runs once per document");

            for cycle in 0..3 {
                let renderer = frame_state().expect("frame").3;
                let recovering = format!("recovering-{cycle}");
                inspect(&fixture, &tab, &navigate(&recovering)).await;
                let expected = json!(format!("/{recovering}"));
                eventually(async || {
                    (inspect_session(&fixture, &session, "location.pathname").await == expected)
                        .then_some(())
                })
                .await;
                let crash = tokio::time::timeout(
                    Duration::from_secs(1),
                    connection.call(Some(&session), "Page.crash", json!({})),
                )
                .await;
                assert!(
                    !matches!(crash, Ok(Err(_))),
                    "the crash of {recovering} was refused: {crash:?}"
                );
                eventually(async || frame_state().filter(|state| state.3 > renderer)).await;
                inspect(&fixture, &tab, &navigate(&format!("reloaded-{cycle}"))).await;
                eventually(async || {
                    frame_state()
                        .filter(|state| state.0 == session && state.2 && state.3 > renderer)
                })
                .await;
                let page = format!("reloaded-{cycle}");
                let recovered = settled_helper_runs(&fixture, &session, &frame, &page).await;
                assert_eq!(recovered, baseline, "{page}");
            }

            for page in ["third", "fourth"] {
                inspect(&fixture, &tab, &navigate(page)).await;
                let runs = settled_helper_runs(&fixture, &session, &frame, page).await;
                assert_eq!(runs, baseline, "{page}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

async fn settled_helper_runs(fixture: &Fixture, session: &str, frame: &str, page: &str) -> i64 {
    eventually(async || helper_runs(fixture, session, frame, page).await).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    helper_runs(fixture, session, frame, page)
        .await
        .expect("helper runs")
}

async fn await_barrier(
    messages: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
    writer: &mut tokio::io::DuplexStream,
    check: impl Fn(&Value),
) {
    bounded(async {
        loop {
            let message = messages
                .recv()
                .await
                .expect("the connection stayed open until the barrier");
            check(&message);
            if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                return;
            }
            if message.get("id").is_some() {
                reply(writer, json!({"id":message["id"],"result":{}})).await;
            }
        }
    })
    .await;
}

async fn await_session_registration(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    session: &str,
) -> Value {
    loop {
        let message = read_message(reader).await;
        if message["sessionId"] != session {
            continue;
        }
        assert_ne!(
            message["method"], "Runtime.runIfWaitingForDebugger",
            "a debugger release before the picker registration: {message}"
        );
        if is_picker_registration(&message) {
            return message;
        }
        if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

async fn set_up_frame_rejecting(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    rejected: &str,
) -> Vec<String> {
    let mut methods = Vec::new();
    loop {
        let message = read_message(reader).await;
        let method = message["method"].as_str().unwrap_or_default();
        if message["sessionId"] == "frame" {
            methods.push(if is_picker_registration(&message) {
                "registration".to_owned()
            } else {
                method.to_owned()
            });
        }
        if method == "Runtime.runIfWaitingForDebugger" && message["sessionId"] == "frame" {
            return methods;
        }
        if method == rejected && message["sessionId"] == "frame" {
            reply(
                writer,
                json!({"id":message["id"],"error":{"code":-32000,"message":"rejected"}}),
            )
            .await;
        } else if method == "Page.getFrameTree" {
            reply(writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
        } else if method == "Page.createIsolatedWorld" {
            answer_world(writer, &message).await;
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_whose_runtime_domain_is_rejected_is_still_set_up_and_resumed() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            attach_frame(&mut writer, "frame").await;
            let methods = set_up_frame_rejecting(&mut reader, &mut writer, "Runtime.enable").await;
            assert_eq!(
                methods
                    .iter()
                    .filter(|method| *method == "Runtime.enable")
                    .count(),
                1,
                "{methods:?}"
            );
            for required in [
                "Page.enable",
                "Fetch.enable",
                "Target.setAutoAttach",
                "registration",
                "Page.getFrameTree",
                "Runtime.runIfWaitingForDebugger",
            ] {
                assert!(
                    methods.iter().any(|method| method == required),
                    "{required}: {methods:?}"
                );
            }
            assert!(tab.document.borrow().isolated_sessions["frame"].ready);
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_late_permanent_registration_is_recorded_and_never_repeated() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            let registration_state = || tab.document.borrow().isolated_sessions["frame"].registration;
            attach_frame(&mut writer, "frame").await;
            let registration = await_registration(&mut reader, &mut writer).await;
            let mut registrations = 0;
            let mut evaluations = 0;
            drive_frame_recovery(&mut reader, &mut writer, &mut registrations, &mut evaluations, true, SetupOrder::after_registration("frame"))
                .await;
            assert!(registration_state() == super::super::tab::PickerRegistration::Pending);

            let mut batch = frame_crash("frame");
            batch.push(json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"frame","params":{}}));
            write_batch(&mut writer, batch).await;
            drive_frame_recovery(&mut reader, &mut writer, &mut registrations, &mut evaluations, true, SetupOrder::new("frame"))
                .await;
            assert_eq!(registrations, 0, "a registration while the first is uncertain");

            reply(&mut writer, json!({"id":registration["id"],"result":{"identifier":"late"}})).await;
            eventually(async || {
                (registration_state() == super::super::tab::PickerRegistration::Registered)
                    .then_some(())
            })
            .await;
            let mut batch = frame_crash("frame");
            batch.push(json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"frame","params":{}}));
            write_batch(&mut writer, batch).await;
            drive_frame_recovery(&mut reader, &mut writer, &mut registrations, &mut evaluations, true, SetupOrder::new("frame"))
                .await;
            assert_eq!(registrations, 0, "a registration after the late success");
            assert_eq!(evaluations, 3);
            eventually(async || (testing::pending_calls(&connection) == 0).then_some(())).await;
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_committing_twice_during_world_creation_is_initialized_once() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let commit = |loader: &str| json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"target","loaderId":loader,"url":format!("http://127.0.0.1/{loader}")}}});
            reply(&mut writer, commit("first")).await;
            let first = loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "{message}");
                if message["method"] == "Page.createIsolatedWorld" {
                    break message;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            };
            write_batch(&mut writer, vec![
                commit("second"),
                json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"id":8,"uniqueId":"second-world","name":"garcon","origin":"","auxData":{"frameId":"child","isDefault":false,"type":"isolated"}}}}),
                json!({"id":first["id"],"result":{"executionContextId":8}}),
            ])
            .await;
            let mut creations = 1;
            loop {
                let message = read_message(&mut reader).await;
                if message["method"] == "Page.createIsolatedWorld" {
                    creations += 1;
                    reply(&mut writer, json!({"id":message["id"],"result":{"executionContextId":8}})).await;
                } else if is_picker_evaluation(&message) {
                    assert_eq!(creations, 2, "the first pass evaluated the second document");
                    assert_eq!(message["params"]["uniqueContextId"], "second-world");
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    break;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "a second evaluation: {message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_shutdown_forgets_an_unanswered_frame_registration() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            let tab = super::super::runtime::testing::install_browser(
                &runtime,
                Rc::clone(&connection),
                "target",
                "session",
            );
            attach_frame(&mut writer, "frame").await;
            let registration = await_registration(&mut reader, &mut writer).await;
            let tree = await_before_release(&mut reader, &mut writer, |message| {
                message["method"] == "Page.getFrameTree"
            })
            .await;
            reply(&mut writer, json!({"id":tree["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
            read_until(&mut reader, &mut writer, "Runtime.runIfWaitingForDebugger").await;
            expect_picker_installation(&mut reader, &mut writer, "frame", &["frame"]).await;
            assert!(
                tab.document.borrow().isolated_sessions["frame"].registration
                    == super::super::tab::PickerRegistration::Pending
            );
            runtime.shutdown();
            let mut messages = forward(reader);
            let observed = async {
                eventually(async || (testing::pending_calls(&connection) == 0).then_some(())).await;
                reply(&mut writer, json!({"id":registration["id"],"result":{}})).await;
                settle_tasks().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            };
            tokio::pin!(observed);
            loop {
                tokio::select! {
                    () = &mut observed => break,
                    message = messages.recv() => {
                        let message = message.expect("the connection stayed open");
                        assert_ne!(message["sessionId"], "frame", "a command after shutdown: {message}");
                    }
                }
            }
            while let Ok(message) = messages.try_recv() {
                assert_ne!(message["sessionId"], "frame", "a command after shutdown: {message}");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_rejected_world_creation_uses_the_world_already_reported() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            write_batch(&mut writer, vec![
                json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"id":9,"uniqueId":"known-world","name":"garcon","origin":"","auxData":{"frameId":"known","isDefault":false,"type":"isolated"}}}}),
                json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"known","parentId":"target","url":"http://127.0.0.1/known"}}}),
            ])
            .await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "{message}");
                if message["method"] == "Page.createIsolatedWorld" {
                    reply(&mut writer, json!({"id":message["id"],"error":{"code":-32000,"message":"rejected"}})).await;
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            let evaluation = loop {
                let message = read_message(&mut reader).await;
                if is_picker_evaluation(&message) {
                    break message;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            };
            assert_eq!(evaluation["params"]["uniqueContextId"], "known-world");
            runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reloading_a_page_with_frames_keeps_initialization_state_bounded() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|path: &str| match path {
                "/child" => html("<title>Child</title><select><option>Alpha</option></select>"),
                _ => html(
                    "<title>Framed</title><iframe src=\"/child\"></iframe><iframe src=\"/child\"></iframe>",
                ),
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            let live = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|candidate| candidate.id == tab.tab_id)
                .expect("tab");
            let settled = || {
                let document = live.document.borrow();
                let queued: usize = document
                    .picker_installs
                    .values()
                    .map(|install| install.frames.len() + install.batch.len())
                    .sum();
                let worlds: usize = document.worlds.values().map(|frames| frames.len()).sum();
                (queued, worlds)
            };
            for _ in 0..5 {
                inspect(&fixture, &tab, "location.reload()").await;
                tokio::time::sleep(Duration::from_millis(300)).await;
                let (queued, worlds) = eventually(async || {
                    let state = inspect(&fixture, &tab, "document.readyState === 'complete' && frames.length === 2").await;
                    (state == true).then_some(())?;
                    let current = settled();
                    (current.0 == 0).then_some(current)
                })
                .await;
                assert_eq!(queued, 0);
                assert!(worlds <= 3, "{worlds} tracked worlds for three documents");
            }
            fixture.runtime.shutdown();
        })
        .await;
}

async fn requeue() {
    let mut requeued = false;
    std::future::poll_fn(|context| {
        if std::mem::replace(&mut requeued, true) {
            std::task::Poll::Ready(())
        } else {
            context.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_select_in_a_javascript_url_frame_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_: &str| {
                html(r#"<title>Generated</title><style>body { margin: 0 } iframe { position: fixed; left: 0; top: 0; width: 400px; height: 300px; border: 0 }</style><iframe id="generated" src="javascript:'<style>body{margin:0} select{position:fixed;left:20px;top:20px;width:160px;height:32px} option[value=beta]{background:rgb(0,200,0)}</style><script>window.log=[]</script><select id=choice><option value=alpha>Alpha<option value=beta>Beta</select>'"></iframe>"#)
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            let framed = format!(
                "document.getElementById('generated').contentWindow.eval({})",
                serde_json::to_string(&probe("choice")).expect("probe")
            );
            settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            let generated = child_frame(&fixture, &tab, 0).await;
            assert_eq!(activation_capture_listeners(&fixture, &tab, &generated).await, [1, 1]);
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 100.0, 36.0).await;
            let opened = settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            painted(&fixture, &tab, |run| run == 0).await;
            fixture.runtime.shutdown();
        })
        .await;
}

async fn settle_tasks() {
    for _ in 0..64 {
        requeue().await;
    }
}

async fn garcon_world_context(fixture: &Fixture, tab: &BrowserTab, frame: &str) -> (String, Value) {
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)
        .expect("tab");
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    let world = connection
        .call(
            Some(&live.session_id),
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": "garcon"}),
        )
        .await
        .expect("garcon world");
    (live.session_id.clone(), world["executionContextId"].clone())
}

async fn activation_capture_listeners(
    fixture: &Fixture,
    tab: &BrowserTab,
    frame: &str,
) -> Vec<usize> {
    let (session, context) = garcon_world_context(fixture, tab, frame).await;
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    let window = connection
        .call(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": "window", "contextId": context}),
        )
        .await
        .expect("window");
    let object = window["result"]["objectId"].clone();
    let listeners = connection
        .call(
            Some(&session),
            "DOMDebugger.getEventListeners",
            json!({"objectId": object}),
        )
        .await
        .expect("listeners");
    let _ = connection
        .call(
            Some(&session),
            "Runtime.releaseObject",
            json!({"objectId": object}),
        )
        .await;
    ["mousedown", "keydown"]
        .iter()
        .map(|kind| {
            listeners["listeners"]
                .as_array()
                .expect("listeners")
                .iter()
                .filter(|listener| listener["type"] == *kind && listener["useCapture"] == true)
                .count()
        })
        .collect()
}

async fn child_frame(fixture: &Fixture, tab: &BrowserTab, index: usize) -> String {
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)
        .expect("tab");
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    let tree = connection
        .call(Some(&live.session_id), "Page.getFrameTree", json!({}))
        .await
        .expect("frame tree");
    tree["frameTree"]["childFrames"][index]["frame"]["id"]
        .as_str()
        .expect("child frame")
        .to_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn initializing_an_installed_document_returns_no_object() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            let live = fixture
                .runtime
                .tabs()
                .into_iter()
                .find(|candidate| candidate.id == tab.tab_id)
                .expect("tab");
            let (session, context) = garcon_world_context(&fixture, &tab, &live.target_id).await;
            let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
            let reply = connection
                .call(
                    Some(&session),
                    "Runtime.evaluate",
                    json!({"expression": crate::browser::select_picker::initialization(), "contextId": context}),
                )
                .await
                .expect("evaluate");
            assert_eq!(reply["result"]["type"], "undefined", "{reply}");
            assert!(reply["result"].get("objectId").is_none(), "{reply}");
            fixture.runtime.shutdown();
        })
        .await;
}

async fn drive_frame_with_failing_registrations(
    reader: &mut tokio::io::DuplexStream,
    writer: &mut tokio::io::DuplexStream,
    registrations: &mut usize,
    evaluations: &mut usize,
) {
    let mut resumed = false;
    let mut order = SetupOrder::new("frame");
    loop {
        let message = read_message(reader).await;
        order.observe(&message);
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        if is_picker_registration(&message) {
            *registrations += 1;
            let failure = if *registrations == 1 {
                "rejected"
            } else {
                "Target crashed"
            };
            reply(
                writer,
                json!({"id":message["id"],"error":{"code":-32000,"message":failure}}),
            )
            .await;
        } else if is_picker_evaluation(&message) {
            *evaluations += 1;
            reply(writer, json!({"id":message["id"],"result":{}})).await;
            if resumed {
                return;
            }
        } else if method == "Page.createIsolatedWorld" {
            answer_world(writer, &message).await;
        } else if method == "Page.getFrameTree" {
            order.hold_frame_tree(reader, writer).await;
            reply(writer, json!({"id":message["id"],"result":{"frameTree":{"frame":{"id":"frame","url":"http://localhost/"}}}})).await;
        } else if method == "Runtime.runIfWaitingForDebugger" && message["sessionId"] == "frame" {
            resumed = true;
        } else if message.get("id").is_some() {
            reply(writer, json!({"id":message["id"],"result":{}})).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn failed_permanent_registrations_stop_at_the_attempt_limit() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let mut registrations = 0;
            let mut evaluations = 0;
            attach_frame(&mut writer, "frame").await;
            drive_frame_with_failing_registrations(&mut reader, &mut writer, &mut registrations, &mut evaluations)
                .await;
            for _ in 0..4 {
                let mut batch = frame_crash("frame");
                batch.push(json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"frame","params":{}}));
                write_batch(&mut writer, batch).await;
                drive_frame_with_failing_registrations(&mut reader, &mut writer, &mut registrations, &mut evaluations)
                    .await;
            }
            assert_eq!(registrations, 2);
            assert_eq!(evaluations, 5);
            reply(&mut writer, json!({"sessionId":"frame","method":"Page.frameNavigated","params":{"frame":{"id":"frame","loaderId":"next","url":"http://localhost/next"}}})).await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_registration(&message), "{message}");
                if message["method"] == "Page.createIsolatedWorld" {
                    answer_world(&mut writer, &message).await;
                } else if is_picker_evaluation(&message) {
                    evaluations += 1;
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    break;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            assert_eq!(evaluations, 6);
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_registration(&message) || message["sessionId"] == "barrier", "{message}");
                assert!(!is_picker_evaluation(&message), "an extra evaluation: {message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

const GREEN_AT_DECODER: &str = "async (data, x, y) => {
  const bytes = Uint8Array.from(atob(data), (character) => character.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
  const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
  const context = canvas.getContext('2d');
  context.drawImage(bitmap, 0, 0);
  const pixels = context.getImageData(Math.max(0, x - 3), Math.max(0, y - 3), 7, 7).data;
  let green = 0;
  for (let offset = 0; offset < pixels.length; offset += 4) {
    if (pixels[offset] < 60 && Math.abs(pixels[offset + 1] - 200) < 60 && pixels[offset + 2] < 60) green += 1;
  }
  return green;
}";

async fn green_at(
    fixture: &Fixture,
    tab: &BrowserTab,
    point: (f64, f64),
    after: u64,
) -> Option<bool> {
    let (data, scale) = fixture
        .sink
        .frames
        .borrow()
        .iter()
        .rev()
        .find(|candidate| candidate.tab_id == tab.tab_id && candidate.seq > after)
        .map(|frame| {
            (
                frame.data_base64.clone(),
                f64::from(frame.width) / frame.viewport_width,
            )
        })?;
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)?;
    let connection = Rc::clone(&fixture.runtime.browser()?.connection);
    let world = connection
        .call(
            Some(&live.session_id),
            "Page.createIsolatedWorld",
            json!({"frameId": live.target_id, "worldName": "garcon-test-decoder"}),
        )
        .await
        .ok()?;
    let expression = format!(
        "({GREEN_AT_DECODER})({}, {}, {})",
        serde_json::to_string(&data).expect("frame data"),
        (point.0 * scale).round(),
        (point.1 * scale).round()
    );
    let reply = connection
        .call(
            Some(&live.session_id),
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": world["executionContextId"], "awaitPromise": true, "returnByValue": true}),
        )
        .await
        .ok()?;
    Some(reply["result"]["value"].as_i64()? >= 40)
}

async fn serve_with_held_script(page: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::task::spawn_local(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::task::spawn_local(async move {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                match request.split_whitespace().nth(1) {
                    Some("/") => {
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                            page.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    }
                    Some("/held.js") => {
                        let _ = socket
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nConnection: close\r\n\r\n")
                            .await;
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                    _ => {
                        let _ = socket
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                }
            });
        }
    });
    format!("http://{address}")
}

#[tokio::test(flavor = "current_thread")]
async fn a_javascript_url_frame_paints_its_picker_before_dom_content_loaded() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve_with_held_script(
                r#"<title>Held</title><style>body { margin: 0 } iframe { position: fixed; left: 0; top: 0; width: 400px; height: 300px; border: 0 }</style><iframe id="generated" src="javascript:'<style>body{margin:0} select{position:fixed;left:20px;top:20px;width:160px;height:32px} option[value=beta]{background:rgb(0,200,0)}</style><script>window.log=[]</script><script defer src=/held.js></script><select id=choice><option value=alpha>Alpha<option value=beta>Beta</select>'"></iframe>"#,
            )
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            let framed = format!(
                "document.getElementById('generated').contentWindow.eval({})",
                serde_json::to_string(&probe("choice")).expect("probe")
            );
            settle_expression(&fixture, &tab, &framed, |state| state["open"] == false).await;
            let ready = "document.getElementById('generated').contentDocument.readyState";
            settle_expression(&fixture, &tab, ready, |state| state == "interactive").await;
            let generated = child_frame(&fixture, &tab, 0).await;
            assert_eq!(activation_capture_listeners(&fixture, &tab, &generated).await, [1, 1]);
            watch_frames(&fixture, &tab).await;
            painted(&fixture, &tab, |run| run == 0).await;
            click(&fixture, &tab, 100.0, 36.0).await;
            let opened = settle_expression(&fixture, &tab, &framed, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            painted(&fixture, &tab, |run| run >= PAINTED_ROW).await;
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            settle_expression(&fixture, &tab, &framed, |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            assert_eq!(inspect(&fixture, &tab, ready).await, json!("interactive"));
            fixture.runtime.shutdown();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_lifecycle_pass_superseded_by_a_commit_leaves_the_new_document_to_its_own_pass() {
    LocalSet::new()
        .run_until(async {
            let runtime = BrowserRuntime::new(BrowserRuntimeOptions::new("picker"));
            let (connection, mut reader, mut writer) = testing::connected();
            super::super::runtime::testing::install_browser(
                &runtime, connection, "target", "session",
            );
            let commit = |loader: &str| json!({"sessionId":"session","method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"target","loaderId":loader,"url":format!("http://127.0.0.1/{loader}")}}});
            reply(&mut writer, commit("first")).await;
            expect_picker_installation(&mut reader, &mut writer, "session", &["child"]).await;
            reply(&mut writer, json!({"sessionId":"session","method":"Page.lifecycleEvent","params":{"frameId":"child","loaderId":"first","name":"DOMContentLoaded","timestamp":1}})).await;
            let lifecycle = loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "{message}");
                if message["method"] == "Page.createIsolatedWorld" {
                    break message;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            };
            write_batch(&mut writer, vec![
                commit("second"),
                json!({"sessionId":"session","method":"Runtime.executionContextCreated","params":{"context":{"id":8,"uniqueId":"second-world","name":"garcon","origin":"","auxData":{"frameId":"child","isDefault":false,"type":"isolated"}}}}),
                json!({"id":lifecycle["id"],"result":{"executionContextId":8}}),
            ])
            .await;
            let mut creations = 0;
            loop {
                let message = read_message(&mut reader).await;
                if message["method"] == "Page.createIsolatedWorld" {
                    creations += 1;
                    reply(&mut writer, json!({"id":message["id"],"result":{"executionContextId":8}})).await;
                } else if is_picker_evaluation(&message) {
                    assert_eq!(creations, 1, "the lifecycle pass evaluated the new document");
                    assert_eq!(message["params"]["uniqueContextId"], "second-world");
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                    break;
                } else if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            attach_frame(&mut writer, "barrier").await;
            loop {
                let message = read_message(&mut reader).await;
                assert!(!is_picker_evaluation(&message), "a second evaluation: {message}");
                if message["sessionId"] == "barrier" && message["method"] == "Page.enable" {
                    break;
                }
                if message.get("id").is_some() {
                    reply(&mut writer, json!({"id":message["id"],"result":{}})).await;
                }
            }
            runtime.shutdown();
        })
        .await;
}

struct SetupOrder {
    session: String,
    seen: Vec<String>,
    tree_answered: bool,
    released: bool,
}

impl SetupOrder {
    async fn hold_frame_tree(
        &mut self,
        reader: &mut tokio::io::DuplexStream,
        writer: &mut tokio::io::DuplexStream,
    ) {
        settle_tasks().await;
        while let Ok(message) =
            tokio::time::timeout(Duration::from_millis(200), read_message(reader)).await
        {
            self.observe(&message);
            if message.get("id").is_some() {
                reply(writer, json!({"id":message["id"],"result":{}})).await;
            }
        }
        self.tree_answered = true;
    }

    fn new(session: &str) -> SetupOrder {
        SetupOrder {
            session: session.to_owned(),
            seen: Vec::new(),
            tree_answered: false,
            released: false,
        }
    }

    fn after_registration(session: &str) -> SetupOrder {
        let mut order = SetupOrder::new(session);
        order.seen = ["Page.enable", "Fetch.enable", "Target.setAutoAttach"]
            .map(str::to_owned)
            .to_vec();
        order
    }

    fn observe(&mut self, message: &Value) {
        if message["sessionId"] != self.session.as_str() {
            return;
        }
        let method = message["method"].as_str().unwrap_or_default();
        if method != "Runtime.runIfWaitingForDebugger" {
            self.seen.push(method.to_owned());
            return;
        }
        assert!(!self.released, "a second debugger release: {:?}", self.seen);
        for required in [
            "Page.enable",
            "Fetch.enable",
            "Target.setAutoAttach",
            "Page.getFrameTree",
        ] {
            assert!(
                self.seen.iter().any(|seen| seen == required),
                "a debugger release before {required}: {:?}",
                self.seen
            );
        }
        assert!(
            self.tree_answered,
            "a debugger release before the frame-tree reply"
        );
        self.released = true;
    }
}

const PAGE_ANIMATIONS: &str = "(() => {
  const animate = (id) => {
    const select = document.getElementById(id);
    const paused = select.animate([{ outlineColor: 'red' }, { outlineColor: 'blue' }], { duration: 10000 });
    paused.pause();
    const finished = select.animate([{ outlineWidth: '1px' }, { outlineWidth: '3px' }], { duration: 1, fill: 'forwards' });
    finished.finish();
    const sized = select.animate([{ width: '140px' }, { width: '140px' }], { duration: 1, fill: 'forwards' });
    sized.finish();
    window.pageAnimations = window.pageAnimations || {};
    window.pageAnimations[id] = { select, paused, finished, sized };
  };
  animate('choice');
  animate('customized');
  return true;
})()";

fn page_animations_kept(id: &str) -> String {
    format!(
        "(() => {{
  const {{ select, paused, finished, sized }} = window.pageAnimations['{id}'];
  const owned = select.getAnimations();
  return {{
    kept: owned.includes(paused) && owned.includes(finished) && owned.includes(sized),
    paused: paused.playState,
    finished: [finished.playState, sized.playState],
    replaced: [paused.replaceState, finished.replaceState, sized.replaceState],
    width: getComputedStyle(select).width,
    total: document.getAnimations().length,
  }};
}})()"
    )
}

#[tokio::test(flavor = "current_thread")]
async fn page_animations_and_customized_selects_are_left_alone() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            inspect(&fixture, &tab, PAGE_ANIMATIONS).await;
            let untouched = |state: &Value| {
                state["kept"] == true
                    && state["paused"] == "paused"
                    && state["finished"] == json!(["finished", "finished"])
                    && state["replaced"] == json!(["active", "active", "active"])
            };
            settle_expression(&fixture, &tab, &page_animations_kept("choice"), |state| {
                untouched(state) && state["total"] == 6
            })
            .await;

            click(&fixture, &tab, 120.0, 56.0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 8
            })
            .await;
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "choice", |state| {
                state["open"] == false && state["animations"] == 6
            })
            .await;
            let choice = inspect(&fixture, &tab, &page_animations_kept("choice")).await;
            assert!(untouched(&choice), "{choice}");
            assert_eq!(
                choice["width"], "140px",
                "the page animation lost its width"
            );

            click(&fixture, &tab, 680.0, 276.0).await;
            let opened = settle(&fixture, &tab, "customized", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            assert_eq!(
                opened["animations"], 6,
                "Garcon effects on a customized select"
            );
            let customized = inspect(&fixture, &tab, &page_animations_kept("customized")).await;
            assert!(
                untouched(&customized) && customized["total"] == 6,
                "{customized}"
            );
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "customized", |state| state["open"] == false).await;
            let customized = inspect(&fixture, &tab, &page_animations_kept("customized")).await;
            assert!(
                untouched(&customized) && customized["total"] == 6,
                "{customized}"
            );

            inspect(
                &fixture,
                &tab,
                "document.getElementById('customized').focus()",
            )
            .await;
            press(&fixture, &tab, " ", "Space", 0).await;
            let opened = settle(&fixture, &tab, "customized", |state| {
                state["open"] == true && state["visible"] == true
            })
            .await;
            assert_eq!(
                opened["animations"], 6,
                "Garcon effects on a customized select"
            );
            let customized = inspect(&fixture, &tab, &page_animations_kept("customized")).await;
            assert!(
                untouched(&customized) && customized["total"] == 6,
                "{customized}"
            );
            press(&fixture, &tab, "Escape", "Escape", 0).await;
            settle(&fixture, &tab, "customized", |state| state["open"] == false).await;
            fixture.runtime.shutdown();
        })
        .await;
}

const STRICT_STATE: &str = "(() => {
  const select = document.querySelector('select');
  const option = select.options[1];
  const own = select.getBoundingClientRect();
  const box = option.getBoundingClientRect();
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  return {
    open: select.matches(':open'),
    appearance: getComputedStyle(select).appearance,
    animations: document.getAnimations().length,
    center: { x: own.x + own.width / 2, y: own.y + own.height / 2 },
    box: { x: box.x, y: box.y, width: box.width, height: box.height },
    x, y,
    visible: box.width > 0 && box.height > 0 && document.elementFromPoint(x, y) === option,
    value: select.value,
  };
})()";

async fn strict_state(fixture: &Fixture, tab: &BrowserTab) -> Value {
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)
        .expect("tab");
    let (session, context) = garcon_world_context(fixture, tab, &live.target_id).await;
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    connection
        .call(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": STRICT_STATE, "contextId": context, "returnByValue": true}),
        )
        .await
        .expect("garcon evaluation")["result"]["value"]
        .clone()
}

async fn settle_strict(
    fixture: &Fixture,
    tab: &BrowserTab,
    condition: impl Fn(&Value) -> bool,
) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        last = strict_state(fixture, tab).await;
        if condition(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the strict page did not settle within 10 s; last state: {last}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_page_with_a_strict_content_security_policy_paints_its_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let origin = serve(Rc::new(|_: &str| {
                (
                    200,
                    "Content-Type: text/html\r\nContent-Security-Policy: style-src 'none'; script-src 'none'"
                        .to_owned(),
                    "<!doctype html><title>Strict</title><select><option value=\"alpha\">Alpha</option><option value=\"beta\">Beta</option></select>".to_owned(),
                )
            }))
            .await;
            let tab = open_as(&fixture, BrowserActor::User, &format!("{origin}/")).await;
            eventually(async || {
                current_tab(&fixture.runtime, &tab.tab_id)
                    .await
                    .filter(|current| current.title == "Strict" && !current.loading)
            })
            .await;
            let closed = settle_strict(&fixture, &tab, |state| state["open"] == false).await;
            assert_eq!(closed["appearance"], "auto");
            let styled = inspect(
                &fixture,
                &tab,
                "(() => { const style = document.createElement('style'); style.textContent = 'select { width: 300px }'; document.head.append(style); const width = getComputedStyle(document.querySelector('select')).width; style.remove(); return width; })()",
            )
            .await;
            let width = styled.as_str().expect("the computed width of the strict page");
            assert!(width.ends_with("px"), "{styled}");
            assert_ne!(width, "300px", "the policy does not block inline styles");
            watch_frames(&fixture, &tab).await;
            let before = eventually(async || latest_frame_seq(&fixture, &tab)).await;
            let readable = |(bright, dark): (i64, i64)| dark >= 20 && bright >= 200;
            let (x, y) = (
                closed["center"]["x"].as_f64().expect("x"),
                closed["center"]["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            let opened = settle_strict(&fixture, &tab, |state| {
                state["open"] == true && state["visible"] == true && state["animations"] == 2
            })
            .await;
            let blank = painted_contrast(&fixture, &tab, &opened["box"], |seq| seq == before)
                .await
                .expect("the frame captured before opening");
            assert!(!readable(blank), "the closed frame already shows the option: {blank:?}");
            let mut shown = None;
            for _ in 0..100 {
                shown = painted_contrast(&fixture, &tab, &opened["box"], |seq| seq > before).await;
                if shown.is_some_and(readable) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(shown.is_some_and(readable), "the Beta option is not painted: {shown:?}");
            let (x, y) = (
                opened["x"].as_f64().expect("x"),
                opened["y"].as_f64().expect("y"),
            );
            click(&fixture, &tab, x, y).await;
            let selected = settle_strict(&fixture, &tab, |state| {
                state["value"] == "beta" && state["open"] == false && state["animations"] == 0
            })
            .await;
            assert_eq!(selected["appearance"], "auto");
            fixture.runtime.shutdown();
        })
        .await;
}

async fn in_garcon_world(fixture: &Fixture, tab: &BrowserTab, expression: &str) -> Value {
    let live = fixture
        .runtime
        .tabs()
        .into_iter()
        .find(|candidate| candidate.id == tab.tab_id)
        .expect("tab");
    let (session, context) = garcon_world_context(fixture, tab, &live.target_id).await;
    let connection = Rc::clone(&fixture.runtime.browser().expect("browser").connection);
    connection
        .call(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": context, "returnByValue": true}),
        )
        .await
        .expect("garcon evaluation")["result"]["value"]
        .clone()
}

const COUNT_CREATED_ANIMATIONS: &str = "(() => {
  const Original = globalThis.Animation;
  globalThis.createdAnimations = 0;
  globalThis.Animation = class extends Original {
    constructor(...parts) {
      super(...parts);
      globalThis.createdAnimations += 1;
    }
  };
  return true;
})()";

#[tokio::test(flavor = "current_thread")]
async fn selects_with_an_explicit_size_of_one_or_zero_paint_their_picker() {
    LocalSet::new()
        .run_until(async {
            let Some(fixture) = start_fixture().await else {
                return;
            };
            let tab = open_selects(&fixture).await;
            watch_frames(&fixture, &tab).await;
            for (id, x, y) in [
                ("choice", 120.0, 56.0),
                ("sizeOne", 880.0, 496.0),
                ("sizeZeroOne", 880.0, 576.0),
                ("sizeZero", 880.0, 656.0),
            ] {
                let chosen = choose_visible_beta(&fixture, &tab, id, x, y).await;
                assert_eq!(chosen["appearance"], "auto", "{id}");
            }
            fixture.runtime.shutdown();
        })
        .await;
}
