import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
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
