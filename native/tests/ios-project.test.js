import { expect, test } from 'bun:test';
import { readFileSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { PNG } from 'pngjs';
import { iconVariants, validateIcon } from '../scripts/ios-app.js';
import { Window } from 'happy-dom';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const config = JSON.parse(read('../src-tauri/tauri.conf.json'));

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
  expect(read(root + 'mod.rs')).toContain('include_str!("../../../shared/bridge/bridge.js")');
  expect(body('handle_navigation')).toMatch(/if (?:crate::platform::)?is_local_launcher_url\([^)]*\)\s*\{\s*None\s*\}\s*else\s*\{\s*current_webview_url\(/);
  const termination = body('handle_content_process_terminate');
  expect(termination).toMatch(/set_steer_shortcut_active\(ctx, false\)[\s\S]*ReloadActive[\s\S]*defer_main\(/);
  expect(termination).toContain('termination_recovery_is_current');
  expect(termination).not.toContain('emit_chooser_update');
  expect(termination).not.toContain('.url()');
  expect(body('bridge_script')).toContain('bridge_script_with_hardware(dev_url, can_close_window, hardware_keyboard_connected())');
  const options = body('bridge_script_with_hardware');
  expect(options).toContain('"platform": "ios"');
  expect(options).toContain('"canCloseWindow": can_close_window');
  expect(options).toContain('"hardwareKeyboardConnected": hardware_keyboard');
  expect(options).toContain('"launcherOrigin": dev_origin');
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

const root = resolve(import.meta.dir, '../ios/Garcon');

test('Swift policies are independent of UI and platform URL parsers', () => {
  const files = [...new Bun.Glob('Policy/*.swift').scanSync(root)];
  expect(files.length).toBeGreaterThanOrEqual(5);
  for (const path of files) {
    expect(readFileSync(resolve(root, path), 'utf8')).not.toMatch(/\b(?:UIKit|WebKit|URLComponents|NSURLComponents|NSURL)\b|\bURL\s*\(/);
  }
});

test('Swift app uses public APIs without runtime replacement', () => {
  for (const path of new Bun.Glob('**/*.swift').scanSync(root)) {
    expect(readFileSync(resolve(root, path), 'utf8')).not.toMatch(/WKContentView|method_exchangeImplementations|method_setImplementation|class_replaceMethod|class_addMethod|object_setClass|valueForKey|setValue:forKey|forKeyPath:|value\(forKey:|setValue\(.*forKey:/);
  }
});

test('the iOS asset catalog ships three opaque RGB icons', () => {
  const icons = resolve(root, 'Resources/Assets.xcassets/AppIcon.appiconset');
  const catalog = JSON.parse(readFileSync(resolve(icons, 'Contents.json'), 'utf8'));
  expect(catalog.images.map(image => image.filename)).toEqual(iconVariants.map(variant => variant.filename));
  for (const variant of iconVariants) {
    const bytes = readFileSync(resolve(icons, variant.filename));
    expect(bytes[25]).toBe(2);
    const image = PNG.sync.read(bytes);
    expect([image.width, image.height]).toEqual([1024, 1024]);
    validateIcon(image, variant);
  }
});

test('the iOS asset catalog ships the rounded Jade logo for the chooser header', () => {
  const logoSet = resolve(root, 'Resources/Assets.xcassets/Logo.imageset');
  const catalog = JSON.parse(readFileSync(resolve(logoSet, 'Contents.json'), 'utf8'));
  expect(catalog.images.map(image => [image.filename, image.scale])).toEqual([
    ['Logo.png', '1x'], ['Logo@2x.png', '2x'], ['Logo@3x.png', '3x'],
  ]);
  for (const [size, entry] of [48, 96, 144].entries()) {
    const image = PNG.sync.read(readFileSync(resolve(logoSet, catalog.images[size].filename)));
    expect([image.width, image.height]).toEqual([entry, entry]);
    const alpha = (x, y) => image.data[(y * image.width + x) * 4 + 3];
    const rgb = (x, y) => [...image.data.subarray((y * image.width + x) * 4, (y * image.width + x) * 4 + 3)];
    expect(alpha(0, 0)).toBe(0);
    expect(rgb(Math.round(entry * 0.02), Math.round(entry * 0.5))).toEqual([255, 255, 255]);
    let jade = 0;
    for (let y = Math.round(entry * 0.3); y < entry * 0.7; y++) {
      for (let x = Math.round(entry * 0.1); x < entry * 0.9; x++) {
        const [r, g] = rgb(x, y);
        if (g > r + 15) jade++;
      }
    }
    expect(jade).toBeGreaterThan(entry * entry * 0.05);
  }
});
