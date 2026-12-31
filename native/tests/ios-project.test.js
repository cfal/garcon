import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { PNG } from 'pngjs';
import { iconVariants, validateIcon } from '../scripts/ios-app.js';
import { Window } from 'happy-dom';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');

function withPlist(name, check) {
  return async () => {
    const window = new Window();
    try {
      const plist = new window.DOMParser().parseFromString(read('../ios/' + name), 'application/xml');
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

test('privacy manifest declares no tracking or collection and only file timestamp access', withPlist('Garcon/Resources/PrivacyInfo.xcprivacy', dict => {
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

test('iPad metadata permits multitasking and all interface orientations', withPlist('Config/Info.plist', dict => {
  const scene = following(dict, 'UIApplicationSceneManifest', 'dict');
  expect(scene.children.length).toBe(2);
  following(scene, 'UIApplicationSupportsMultipleScenes', 'true');
  following(dict, 'UIApplicationSupportsIndirectInputEvents', 'true');
  following(dict, 'UIRequiresFullScreen', 'false');
  const orientations = following(dict, 'UISupportedInterfaceOrientations~ipad', 'array');
  expect([...orientations.children].map(entry => entry.textContent)).toEqual([
    'UIInterfaceOrientationPortrait',
    'UIInterfaceOrientationLandscapeLeft', 'UIInterfaceOrientationLandscapeRight', 'UIInterfaceOrientationPortraitUpsideDown',
  ]);
}));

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

test('iOS scripts use the Swift project exclusively', () => {
  for (const name of new Bun.Glob('{ios-*,archive-ios.js,smoke-ios*.js,verify-ios-release.ts}').scanSync(resolve(import.meta.dir, '../scripts'))) {
    expect(read('../scripts/' + name), name).not.toContain('src-tauri');
  }
  const project = Bun.YAML.parse(read('../ios/project.yml'));
  expect(project.targets.Garcon.type).toBe('application');
  expect(project.targets.Garcon.dependencies).toContainEqual({ sdk: 'GameController.framework' });
});
