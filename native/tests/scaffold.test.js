import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { Window } from 'happy-dom';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const config = JSON.parse(read('../src-tauri/tauri.conf.json'));
const workflow = Bun.YAML.parse(read('../../.github/workflows/native-app.yml'));

test('Linux desktop CI lints the native host after building launcher assets', () => {
  const { steps } = workflow.jobs.desktop;
  const launcher = steps.findIndex(step => step.name === 'Build launcher and icons');
  expect(launcher).toBeGreaterThanOrEqual(0);
  expect(steps[launcher + 1]).toMatchObject({
    if: "runner.os == 'Linux'",
    'working-directory': '.',
    run: 'cargo clippy --locked --manifest-path native/src-tauri/Cargo.toml --all-targets -- -D warnings',
  });
});

test('Apple HTTP allowance is limited to WebView content', async () => {
  const window = new Window();
  try {
    const plist = new window.DOMParser().parseFromString(read('../src-tauri/Info.plist'), 'application/xml');
    const entries = [...plist.querySelector('plist > dict').children];
    expect(entries.slice(0, 2).map(entry => entry.tagName)).toEqual(['key', 'dict']);
    expect(entries[0].textContent).toBe('NSAppTransportSecurity');
    const transport = [...entries[1].children];
    expect(transport.map(entry => entry.tagName)).toEqual(['key', 'true']);
    expect(transport[0].textContent).toBe('NSAllowsArbitraryLoadsInWebContent');
  } finally { await window.happyDOM.close(); }
});

test('iPad metadata permits multitasking and all interface orientations', async () => {
  const window = new Window();
  try {
    const plist = new window.DOMParser().parseFromString(read('../src-tauri/Info.plist'), 'application/xml');
    const entries = [...plist.querySelector('plist > dict').children];
    const following = key => entries[entries.findIndex(entry => entry.tagName === 'key' && entry.textContent === key) + 1];
    expect(following('UIRequiresFullScreen')?.tagName).toBe('false');
    expect([...following('UISupportedInterfaceOrientations~ipad').querySelectorAll('string')].map(entry => entry.textContent)).toEqual([
      'UIInterfaceOrientationPortrait', 'UIInterfaceOrientationPortraitUpsideDown',
      'UIInterfaceOrientationLandscapeLeft', 'UIInterfaceOrientationLandscapeRight',
    ]);
  } finally { await window.happyDOM.close(); }
});

test('only the bundled launcher receives narrowly enumerated native permissions', () => {
  const capability = JSON.parse(read('../src-tauri/capabilities/launcher.json'));
  expect(config.identifier).toBe('com.garconcloud.garcon');
  expect(config.version).toBe('../../package.json');
  expect(config.build.frontendDist).toBe('../dist');
  expect(config.app.withGlobalTauri).toBe(false);
  expect(config.app.security.capabilities).toEqual(['launcher']);
  expect(capability.remote).toBeUndefined();
  expect(capability.local).toBe(true);
  expect(capability.windows).toEqual(['main']);
  expect(capability.permissions).toEqual(['allow-server-choices', 'allow-connect-server', 'allow-cancel-chooser', 'allow-remove-recent', 'allow-retry-connection', 'allow-cancel-connection', 'allow-show-connection']);
  expect(read('../src-tauri/build.rs')).toContain('AppManifest::new().commands');
});

test('remote bridge uses host navigation requests, without native command permission', () => {
  const bridge = read('../src-tauri/bridge.js');
  expect(bridge).toContain("window.location.assign('garcon-host://switch-server/')");
  expect(bridge).not.toContain('invoke');
  expect(bridge).not.toContain('connect_server');
  expect(read('../src-tauri/src/host.rs')).toContain('host.request_chooser(Some(id)');
});

test('iOS webview enhancements use public extension points without private API swizzling', () => {
  const lib = read('../src-tauri/src/lib.rs');
  const ios = read('../src-tauri/src/ios_webview.rs');
  expect(lib).toContain('if ios_webview::is_ipad()');
  expect(lib).toContain('.with_input_accessory_view_builder(|_| None)');
  expect(lib).toContain('.on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)');
  expect(lib).toContain('.initialization_script(ios_webview::bridge_script(');
  expect(lib).toContain('ios_webview::install(&chooser)?');
  expect(lib).toContain('.on_page_load(move |window, payload|');
  expect(ios).toContain('clear_input_assistant');
  expect(ios).toContain('webview.inputAssistantItem()');
  expect(ios).toContain('leadingBarButtonGroups().is_empty()');
  expect(ios).toContain('trailingBarButtonGroups().is_empty()');
  expect(ios).toContain('setLeadingBarButtonGroups');
  expect(ios).toContain('setTrailingBarButtonGroups');
  expect(ios).toContain('arm_connection_timeout');
  expect(ios).toContain('arm_reload_timeout');
  expect(ios).toContain('handle_committed_page_load');
  expect(ios).toContain('stop_loading');
  expect(ios).toContain('stopLoading');
  expect(ios).toContain('CHOOSER_UPDATE_EVENT');
  expect(ios).toContain('host.attempt.is_some()');
  expect(ios).toContain('webview_is_loading');
  expect(ios).toContain('isLoading');
  expect([...ios.matchAll(/reconcile_load_state\(loading\)/g)].length).toBeGreaterThanOrEqual(4);
  expect(ios).toMatch(/fn navigate_to_active[\s\S]*mark_reload_dispatched/);
  expect(ios).toContain('note_in_mount_navigation');
  expect(ios).toMatch(/fn arm_reload_timeout[\s\S]*reconcile_load_state\(loading\)[\s\S]*stop_loading\(&window\)/);
  expect(ios).toMatch(/SingleWebviewNavigation::Allow[\s\S]*update_steer_shortcut/);
  expect(ios).toContain('UIKeyboardWillShowNotification');
  expect(ios).toContain('UIKeyboardWillChangeFrameNotification');
  expect(ios).toContain('UIKeyboardDidShowNotification');
  expect(ios).toContain('addObserverForName_object_queue_usingBlock');
  expect(ios).toContain('handle_page_load');
  expect(ios).toContain('addScriptMessageHandler_name');
  expect(ios).toContain('KEYBOARD_MESSAGE_HANDLER');
  expect(ios).not.toContain('WRY_WEBVIEW_CLASS');
  expect(ios).not.toContain('persistent_input_assistant');
  expect(ios).not.toContain('ASSISTANT_SELECTOR');
  expect(ios).not.toContain('garcon-host://steer-shortcut');
  expect(ios).toContain('UIKeyCommand::keyCommandWithInput_modifierFlags_action');
  expect(ios).toContain('setWantsPriorityOverSystemBehavior(true)');
  expect(ios).toContain('controller.addKeyCommand');
  expect(ios).toContain('controller.removeKeyCommand');
  expect(ios).toContain('UIAlertController::alertControllerWithTitle_message_preferredStyle');
  expect(ios).toContain('controller.presentedViewController()');
  expect(ios).toContain('openURL_options_completionHandler');
  expect(ios).toContain('tauri::async_runtime::spawn');
  expect(ios).not.toContain('handle_new_window');
  for (const source of [lib, ios]) {
    for (const forbidden of ['WKContentView', 'method_exchangeImplementations', 'valueForKey:', 'setValue:forKey:']) {
      expect(source).not.toContain(forbidden);
    }
  }
});

test('server pages retain browser file drag and drop instead of native path events', () => {
  for (const owner of ['host.rs', 'lib.rs']) {
    expect(read(`../src-tauri/src/${owner}`)).toContain('.disable_drag_drop_handler()');
  }
});

test('desktop chrome keeps controls without custom recovery hotkeys or a reload dialog', () => {
  const chrome = read('../src-tauri/src/chrome.rs');
  expect(chrome).toContain('window.hide_menu()?');
  expect(chrome).not.toContain('connect_key_press_event');
  expect(chrome).toContain('header.set_show_close_button(true)');
  expect(chrome).toContain('"Open server"');
  expect(read('../src-tauri/src/lib.rs')).toContain('chrome::show_initial(');
  expect(read('../src-tauri/src/host.rs')).toContain('chrome::prepare(');
  const host = read('../src-tauri/src/host.rs');
  expect(host).not.toContain('CmdOrCtrl');
  expect(host).not.toContain('acknowledged');
  expect(host).toMatch(/^#\[tauri::command\]\r?\n(?:pub(?:\([^)]*\))? )?async fn connect_server\(/m);
  expect(host).toContain('.focused(cfg!(target_os = "linux"))');
  expect(chrome).toContain('window.as_ref().set_focus()');
});

test('CI builds all five platform families without distribution secrets', () => {
  const desktop = workflow.jobs.desktop.strategy.matrix.include;
  expect(desktop.map(row => row.target)).toEqual([
    'x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc',
    'aarch64-apple-darwin', 'x86_64-apple-darwin',
  ]);
  expect(desktop.filter(row => row.target.endsWith('-apple-darwin')).map(row => row.runner)).toEqual(['macos-15', 'macos-15-intel']);
  expect(workflow.permissions).toEqual({ contents: 'read' });
  for (const trigger of [workflow.on.push, workflow.on.pull_request]) {
    expect(trigger.paths).toContain('contract/ws-auth.ts');
    expect(trigger.paths).toContain('bunfig.toml');
  }
  const android = workflow.jobs.android.steps.find(step => step.name === 'Build Android APK');
  const androidSetup = workflow.jobs.android.steps.find(step => step.uses === 'android-actions/setup-android@v3');
  expect(androidSetup.with.packages).toBe('platform-tools');
  const androidSdk = workflow.jobs.android.steps.find(step => step.name === 'Install pinned Android SDK and NDK');
  expect(androidSdk.run).toContain("'platforms;android-37.0'");
  expect(android.run).toContain('--debug --apk');
  expect(android.run).toContain('--target aarch64 --target x86_64');
  const ios = workflow.jobs.ios.steps.find(step => step.name === 'Build unsigned simulator app');
  expect(ios.run).toContain('aarch64-sim');
  expect(ios.run).toContain('--no-sign');
  expect(read('../../.github/workflows/native-app.yml')).not.toContain('secrets.');
  for (const job of Object.values(workflow.jobs)) {
    expect(job['continue-on-error']).toBeUndefined();
    const upload = job.steps.find(step => step.uses === 'actions/upload-artifact@v4');
    expect(upload.with['if-no-files-found']).toBe('error');
  }
});
