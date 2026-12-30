import { expect, test } from 'bun:test';
import { mkdirSync, readdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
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

function withPlist(name, check) {
  return async () => {
    const window = new Window();
    try {
      const plist = new window.DOMParser().parseFromString(read('../src-tauri/' + name), 'application/xml');
      check(plist.querySelector('plist > dict'));
    } finally { await window.happyDOM.close(); }
  };
}

function following(dict, key, type) {
  const entries = [...dict.children];
  const index = entries.findIndex(entry => entry.tagName === 'key' && entry.textContent === key);
  expect(index, key).toBeGreaterThanOrEqual(0);
  const value = entries[index + 1];
  expect(value?.tagName, key).toBe(type);
  return value;
}

test('Apple HTTP allowance is limited to WebView content', withPlist('Info.plist', dict => {
  const transport = following(dict, 'NSAppTransportSecurity', 'dict');
  expect(transport.children.length).toBe(2);
  following(transport, 'NSAllowsArbitraryLoadsInWebContent', 'true');
  following(dict, 'ITSAppUsesNonExemptEncryption', 'false');
}));

test('privacy manifest declares no tracking or collection and only file timestamp access', withPlist('PrivacyInfo.xcprivacy', dict => {
  following(dict, 'NSPrivacyTracking', 'false');
  for (const key of ['NSPrivacyTrackingDomains', 'NSPrivacyCollectedDataTypes']) {
    expect(following(dict, key, 'array').children.length).toBe(0);
  }
  const accessed = following(dict, 'NSPrivacyAccessedAPITypes', 'array');
  expect(accessed.children.length).toBe(1);
  const entry = accessed.firstElementChild;
  expect(entry.tagName).toBe('dict');
  expect(following(entry, 'NSPrivacyAccessedAPIType', 'string').textContent).toBe('NSPrivacyAccessedAPICategoryFileTimestamp');
  const reasons = following(entry, 'NSPrivacyAccessedAPITypeReasons', 'array');
  expect([...reasons.children].map(value => [value.tagName, value.textContent])).toEqual([['string', 'C617.1']]);
}));

test('iPad metadata permits multitasking and all interface orientations', withPlist('Info.plist', dict => {
  const scene = following(dict, 'UIApplicationSceneManifest', 'dict');
  expect(scene.children.length).toBe(2);
  following(scene, 'UIApplicationSupportsMultipleScenes', 'true');
  following(dict, 'UIApplicationSupportsIndirectInputEvents', 'true');
  following(dict, 'UIRequiresFullScreen', 'false');
  const orientations = following(dict, 'UISupportedInterfaceOrientations~ipad', 'array');
  expect([...orientations.children].map(entry => entry.textContent)).toEqual([
    'UIInterfaceOrientationPortrait', 'UIInterfaceOrientationPortraitUpsideDown',
    'UIInterfaceOrientationLandscapeLeft', 'UIInterfaceOrientationLandscapeRight',
  ]);
}));

test('only the bundled launcher receives narrowly enumerated native permissions', () => {
  const capability = JSON.parse(read('../src-tauri/capabilities/launcher.json'));
  expect(config.identifier).toBe('com.garconcode.garcon');
  expect(config.version).toBe('../../package.json');
  expect(config.build.frontendDist).toBe('../dist');
  expect(config.app.withGlobalTauri).toBe(false);
  expect(config.app.security.capabilities).toEqual(['launcher']);
  expect(capability.remote).toBeUndefined();
  expect(capability.local).toBe(true);
  expect(capability.windows).toEqual(['main', 'ios-*']);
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
  const root = '../src-tauri/src/ios_webview/';
  const ios = readdirSync(new URL(root, import.meta.url)).filter(file => file.endsWith('.rs')).map(file => read(root + file)).join('\n');
  const body = name => ios.match(new RegExp('fn ' + name + '\\([\\s\\S]*?\\n}'))?.[0] ?? '';
  expect(lib).toContain('if ios_webview::is_ipad()');
  expect(lib).toContain('.with_input_accessory_view_builder(|_| None)');
  expect(lib).toContain('.on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)');
  expect(lib).toContain('.initialization_script(ios_webview::bridge_script(');
  expect(lib).toContain('ios_webview::install(&chooser, intended_scene)?');
  expect(lib).toContain('.on_page_load(move |window, payload|');
  expect(lib).toContain('.on_web_content_process_terminate(');
  expect(lib).toMatch(/#\[cfg\(desktop\)\]\s+let chooser = chooser\.inner_size\(520\.0, 720\.0\)/);
  expect(ios).toContain('handle_content_process_terminate');
  expect(ios).toContain('handle_ios_content_process_terminate');
  expect(lib).not.toContain('requested_by_scene_identifier');
  expect(lib).toContain('if ios_webview::is_application_scene(&scene)');
  expect(lib).toContain('chooser_origin(&options)');
  expect(lib).toContain('scene.downcast::<UIWindowScene>()');
  expect(body('attach_scene').match(/setWindowScene\(Some\(/g)).toHaveLength(2);
  expect(lib).toContain('if let Some(scene) = ios_webview::first_unowned_application_scene()');
  expect(lib).toContain('create_ios_window(app.handle(), scene, None)');
  expect(body('attach_scene')).toContain('first_unowned_application_scene()?');
  expect(ios).toContain('request.setUserActivity(Some(&activity))');
  expect(body('request_chooser_scene')).toContain('addUserInfoEntriesFromDictionary');
  expect(ios).not.toContain('setTargetContentIdentifier');
  expect(ios).not.toContain('.targetContentIdentifier()');
  expect(ios).toContain('options.userActivities()');
  expect(ios).toContain('originSceneId');
  expect(body('handle_window_destroyed')).toContain('setWindowScene(None)');
  expect(ios).toContain('has_empty_non_application_window_scene');
  expect(ios).toContain('UISceneSessionActivationRequest::request()');
  expect(ios).toContain('setRequestingScene(Some(originating_scene))');
  expect(ios).toContain('WINDOW_MESSAGE_HANDLER: &str = "garconWindow"');
  expect(body('handle_bridge_message')).toMatch(/is_trusted_active_message\(main_frame,[\s\S]*if !trusted[\s\S]*WINDOW_MESSAGE_HANDLER\s+if main_frame && payload == "close" && supports_multiple_scenes\(\)/);
  expect(ios).toContain('requestSceneSessionDestruction_options_errorHandler');
  expect(ios).toContain('UISceneSessionActivationRequest::requestWithSession');
  expect(ios).toContain('activateSceneSessionForRequest_errorHandler');
  expect(ios).toContain('colorWithDynamicProvider');
  expect(ios).toContain('244.0 / 255.0');
  expect(ios).toContain('20.0 / 255.0');
  expect(ios).toContain('parent.setBackgroundColor');
  expect(ios).not.toContain('contentInsetAdjustmentBehavior');
  expect(read(root + 'mod.rs')).toContain('include_str!("../../bridge.js")');
  expect(body('handle_navigation')).toMatch(/if (?:crate::platform::)?is_local_launcher_url\([^)]*\)\s*\{\s*None\s*\}\s*else\s*\{\s*current_webview_url\(/);
  const termination = body('handle_content_process_terminate');
  expect(termination).toMatch(/set_steer_shortcut_active\(ctx, false\)[\s\S]*ReloadActive[\s\S]*defer_main\(/);
  expect(termination).toContain('termination_recovery_is_current');
  expect(termination).not.toContain('emit_chooser_update');
  expect(termination).not.toContain('.url()');
  expect(body('bridge_script')).toContain('bridge_script_with_hardware(dev_url, can_close_window, hardware_keyboard_connected())');
  expect(body('bridge_script_with_hardware')).toContain('{can_close_window}, {hardware_keyboard}');
  expect(body('publish_environment')).toMatch(/bridge_script_hardware\.get\(\) != Some\(hardware\)\s*\{\s*refresh_bridge_script\(ctx, hardware\)/);
  const refresh = body('refresh_bridge_script');
  expect(refresh).toContain('controller.userScripts()');
  expect(refresh).toContain('bridge_script_with_hardware(dev_url, can_close, hardware)');
  expect(refresh).toContain('bridge_script_with_hardware(dev_url, can_close, !hardware)');
  expect(refresh).toContain('plan_bridge_script_refresh(&sources, &expected, &stale)');
  expect(refresh).not.toContain('__GARCON_NATIVE__');
  expect(refresh).toContain('BridgeScriptPlan::Missing => return');
  expect(refresh).toMatch(/BridgeScriptPlan::Replace\(index\) => \{\s*[^}]*kept\[index\] = unsafe/);
  expect(refresh).toMatch(/WKUserScriptInjectionTime::AtDocumentStart,\s*true/);
  expect(refresh).toMatch(/controller\.removeAllUserScripts\(\);\s*for script in &kept \{\s*controller\.addUserScript\(script\)/);
  expect(body('hardware_keyboard_connected')).toContain('coalescedKeyboard');
  expect(body('publish_environment')).toContain('hardware_keyboard_connected()');
  expect(body('install')).toMatch(/install_input_assistant_method\(&webview\);\s*clear_input_assistant\(&webview\)/);
  const hook = body('install_input_assistant_method');
  expect(hook).toContain('!idiom_is_ipad(view.mtm())');
  expect(hook).toMatch(/INPUT_ASSISTANT_SUPERCLASS\.set\(parent\)[\s\S]*class_addMethod\(/);
  expect(hook).toContain('Sel::register(c"inputAssistantItem")');
  expect(hook).toContain('c"@@:"');
  const getter = body('input_assistant_item');
  expect(getter).toContain('super(this, parent), inputAssistantItem');
  expect(getter).toContain('!CLEARING_INPUT_ASSISTANT.replace(true)');
  expect(getter).toMatch(/retain\(raw\)[\s\S]*clear_input_assistant_item\(&item\)[\s\S]*\braw\s*}$/);
  const observers = body('install_keyboard_observers');
  expect(observers).toMatch(/WillShowOrChangeFrame => \{\s*clear_input_assistant[\s\S]*defer_main\(ctx, app, \|ctx, _\| clear_input_assistant/);
  expect(observers).toMatch(/if matches!\(kind, DidChange\) \{\s*clear_input_assistant/);
  expect(observers).toMatch(/HardwareChange => publish_environment\(ctx, None, false\)/);
  expect(observers).toContain('(UIKeyboardWillShowNotification, WillShowOrChangeFrame)');
  expect(observers).toContain('(UIKeyboardWillChangeFrameNotification, WillShowOrChangeFrame)');
  expect(observers).toContain('(GCKeyboardDidConnectNotification, HardwareChange)');
  expect(observers).toContain('(GCKeyboardDidDisconnectNotification, HardwareChange)');
  expect(termination).not.toContain('clear_input_assistant');
  expect(body('handle_page_load')).not.toContain('clear_input_assistant');
  expect(ios).toContain('webview.inputAssistantItem()');
  expect(ios).toContain('leadingBarButtonGroups().is_empty()');
  expect(ios).toContain('trailingBarButtonGroups().is_empty()');
  expect(ios).toContain('setLeadingBarButtonGroups');
  expect(ios).toContain('setTrailingBarButtonGroups');
  expect(ios).toContain('arm_connection_timeout');
  expect(ios).toContain('arm_reload_timeout');
  expect(ios).toContain('commit_ios_page');
  expect(ios).toContain('stop_view_loading');
  expect(ios).toContain('stopLoading');
  expect(ios).toContain('emit_chooser_update');
  expect(body('handle_navigation')).toContain('attempt.is_some()');
  expect(ios).toContain('is_loading');
  expect(ios).toContain('isLoading');
  expect(body('lock_reconciled')).toContain('update_steer_shortcut');
  for (const name of ['handle_navigation', 'handle_bridge_message', 'dispatch_steer_or_submit', 'arm_reload_timeout']) {
    expect(body(name)).toContain('lock_reconciled');
  }
  expect(body('navigate_to_active')).toContain('mark_reload_dispatched');
  expect(body('handle_navigation')).toContain('note_in_mount_navigation');
  expect(body('arm_reload_timeout')).toContain('stop_view_loading');
  expect(ios).toContain('UIKeyboardDidChangeFrameNotification');
  expect(ios).toContain('UIKeyboardDidHideNotification');
  expect(ios).not.toContain('UIKeyboardDidShowNotification');
  expect(config.bundle.iOS.frameworks).toContain('GameController');
  expect(ios).toContain('#[link(name = "GameController", kind = "framework")]');
  expect(lib).toMatch(/RunEvent::ExitRequested\s*\{\s*code: None, api, \.\.\s*\} => api\.prevent_exit\(\)/);
  expect(lib).toContain('RunEvent::SceneRequested');
  expect(lib).toContain('ios_webview::handle_window_destroyed(&handle, &label)');
  expect(ios).toContain("static GCKeyboardDidConnectNotification: &'static NSNotificationName");
  expect(ios).toContain('current_webview_url');
  expect(ios).toContain('minimumZoomScale()');
  expect(ios).toContain('UIMenuStandardEdit');
  expect(ios).not.toContain('UIMenuRoot');
  expect(ios).not.toContain('reloadInputViews');
  for (const api of ['UIKeyboardWillHideNotification', 'keyboardLayoutGuide()', 'setUsesBottomSafeArea(false)',
    'setFollowsUndockedKeyboard(false)', 'setBounces(true)', 'sendEvent:', 'buildMenuWithBuilder:',
    'garconAppearance', 'garconPointerPolicy', 'setUnderPageBackgroundColor:',
    'garcon-native-keyboard-env', 'garcon-native-contextmenu']) {
    expect(ios).toContain(api);
  }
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

test('launcher viewport and short landscape layout preserve native safe-area backgrounds', () => {
  expect(read('../src/index.html')).not.toContain('viewport-fit=cover');
  const css = read('../src/launcher.css');
  expect(css).toContain('body { margin: 0; min-height: 100dvh; overflow-y: auto; }');
  expect(css).toContain('@media (pointer: coarse) and (max-height: 500px)');
});

test('iOS simulator fixture exercises bridge denial and timeout recovery without immediate ready responses', () => {
  const smoke = read('../scripts/smoke-ios.js');
  const tests = read('ios/LauncherTests.swift');
  expect(smoke).toContain('host.version !== 1');
  expect(smoke).toContain('host.titlebar');
  expect(smoke).toContain('host.keyboard.setSteerShortcutActive');
  expect(smoke).toContain("internals.invoke('server_choices')");
  expect(smoke).toContain('lifecycle.requestReload');
  expect(smoke).toContain('requestServerChooser');
  expect(smoke).toContain('typeof host.closeWindow');
  expect(tests).toContain('if isIPad');
  expect(tests).toContain('Restored fixture');
  expect(tests).toContain('Close window');
  expect(smoke).toContain('return new Promise(() => {})');
  expect(smoke).toContain('stalledRequests >= 2');
  expect(smoke).toContain("'-resultBundlePath', bundle");
  const diagnostics = workflow.jobs.ios.steps.find(step => step.with?.name === 'native-ios-launch');
  expect(diagnostics.with.path).toContain('native/artifacts/*.xcresult');
  expect(smoke).not.toContain('reportReady');
  expect(smoke).not.toContain('Waiting for fixture');
  expect(tests).toContain('Connection not ready');
  expect(tests).toContain('waitForEnabled(retry, timeout: 25)');
  expect(tests).toContain('cancel.tap()');
  expect(tests).toContain('XCTWaiter.wait(for: [ready], timeout: timeout)');
  expect(tests).toContain('app.buttons["Open server"]');
  expect(tests).toContain('enterInitialURL(fixtureURL, into: input, clearWith: addServer)');
  expect(tests).not.toContain('input.typeText(fixtureURL)');
  const initial = tests.match(/func enterInitialURL\([\s\S]*?\n    }/)?.[0] ?? '';
  expect(initial).toContain('reset.tap()');
  expect(initial).toMatch(/XCTAssertEqual\(field.value as\? String, url\)\s*}$/);
  expect(tests).toMatch(/addServer\.tap\(\)\s*waitForEnabled\(input, timeout: 15\)\s*input\.typeText\(stalledURL\)\s*let stalledTyped = XCTNSPredicateExpectation\(predicate: NSPredicate\(format: "value == %@", stalledURL\), object: input\)/);
  expect(tests).toContain('XCTAssertEqual(XCTWaiter.wait(for: [stalledTyped], timeout: 5), .completed)');
  expect(tests).toContain('rotate(to: .landscapeLeft, settling: submit)');
  expect(tests).toContain('rotate(to: .portrait, settling: submit)');
  expect(tests).toContain('XCTAssertEqual(input.value as? String, fixtureURL)');
  expect(tests).not.toContain('app.swipeUp()');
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
    expect(trigger.paths).not.toContain('codemagic.yaml');
    expect(trigger.paths).toContain('docs/brand/garcon-jade.svg');
  }
  const android = workflow.jobs.android.steps.find(step => step.name === 'Build Android APK');
  const androidSetup = workflow.jobs.android.steps.find(step => step.uses === 'android-actions/setup-android@v3');
  expect(androidSetup.with.packages).toBe('platform-tools');
  const androidSdk = workflow.jobs.android.steps.find(step => step.name === 'Install pinned Android SDK and NDK');
  expect(androidSdk.run).toContain("'platforms;android-37.0'");
  const commands = workflow.jobs.android.steps.map(step => step.run);
  const overlay = commands.indexOf('bun scripts/android-prepare.js');
  expect(overlay).toBeGreaterThan(commands.indexOf('bun run tauri android init --ci --skip-targets-install'));
  expect(overlay).toBeLessThan(commands.indexOf(android.run));
  const release = commands.indexOf('bun run tauri android build --ci --apk --aab --target aarch64 --target x86_64');
  const verify = commands.indexOf('bun scripts/verify-android-release.ts --unsigned --include-aab');
  expect(workflow.jobs.android.steps[release]?.name).toBe('Build unsigned release APK and AAB (R8)');
  expect(workflow.jobs.android.steps[verify]?.name).toBe('Verify unsigned release APK and AAB');
  expect(release).toBeGreaterThan(overlay);
  expect(verify).toBeGreaterThan(release);
  expect(verify).toBeLessThan(commands.indexOf(android.run));
  expect(commands.indexOf('bun run test:android:prepare')).toBeGreaterThan(commands.indexOf(android.run));
  const smoke = workflow.jobs.android.steps.find(step => step.name === 'Android navigation guard and lifecycle regressions').with.script;
  expect(smoke).toContain('for attempt in {1..15}');
  expect(smoke).toContain('test "$ready" = true');
  expect(smoke).toContain('adb shell rm -f /sdcard/r8-ui.xml || true');
  const enabled = 'text="Open server"[^>]*enabled="true"|enabled="true"[^>]*text="Open server"';
  expect(smoke.replaceAll('\\"', '"')).toContain('grep -Eq "' + enabled + '"');
  for (const marker of ['NoSuchMethodError', 'Fatal signal', 'uiautomator dump', 'Update Android System WebView',
    'WebView stopped unexpectedly', 'dumpsys window displays', 'com.garconcode.garcon/.MainActivity']) expect(smoke).toContain(marker);
  expect(android.run).toContain('--debug --apk');
  expect(android.run).toContain('--target aarch64 --target x86_64');
  const ios = workflow.jobs.ios.steps.find(step => step.name === 'Build unsigned simulator app');
  expect(ios.run).toContain('aarch64-sim');
  expect(ios.run).toContain('--no-sign');
  expect(read('../../.github/workflows/native-app.yml')).not.toContain('secrets.');
  const device = workflow.jobs['ios-device'];
  expect(device['runs-on']).toBe('xcode-27');
  expect(device.env).toBeUndefined();
  const selectXcode = device.steps.find(step => step.name === 'Select newest installed Xcode 27');
  if (process.platform !== 'win32') {
    const apps = mkdtempSync(resolve(tmpdir(), 'garcon-xcode-select-'));
    try {
      const envFile = resolve(apps, 'github.env');
      const select = () => Bun.spawnSync(['bash', '-c', `
find() { shift; command find "$APPS" "$@"; }
sudo() { [[ "$1" == xcode-select && "$2" == -s && -d "$3" ]] && printf '%s' "$3"; }
${selectXcode.run}`], { env: { ...process.env, APPS: apps, GITHUB_ENV: envFile } });
      for (const name of ['27.3_beta', '27.3_RC', '27.3_Release_Candidate', '28']) {
        mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
      }
      const absent = select();
      expect(absent.exitCode).toBe(1);
      expect(absent.stderr.toString()).toContain('No Xcode 27 installation found');
      for (const name of ['27', '27.0', '27.1', '27.2']) {
        mkdirSync(resolve(apps, `Xcode_${name}.app/Contents/Developer`), { recursive: true });
      }
      const check = select();
      const expected = resolve(apps, 'Xcode_27.2.app/Contents/Developer');
      expect(check.exitCode, check.stderr.toString()).toBe(0);
      expect(check.stdout.toString()).toBe(expected);
      expect(readFileSync(envFile, 'utf8').trim()).toBe('DEVELOPER_DIR=' + expected);
    } finally {
      rmSync(apps, { recursive: true, force: true });
    }
  }
  expect(device.steps.at(-1).run).toBe('bun native/scripts/ios-device.ts');
  expect(device.steps.some(step => step.uses === 'Swatinem/rust-cache@v2')).toBe(true);
  expect(device.steps.some(step => step.run === 'bash native/scripts/ios-prepare.sh')).toBe(true);
  expect(JSON.stringify(device)).not.toContain('RELEASE_ENV="$GITHUB_ENV"');
  expect(JSON.stringify(device)).not.toMatch(/upload-artifact|signing|secrets\./);
  expect(device.steps.some(step => step.run?.includes('--target aarch64 --no-sign --archive-only'))).toBe(true);
  for (const job of Object.values(workflow.jobs).filter(job => job !== device)) {
    expect(job['continue-on-error']).toBeUndefined();
    const upload = job.steps.find(step => step.uses === 'actions/upload-artifact@v4');
    expect(upload.with['if-no-files-found']).toBe('error');
  }
});
