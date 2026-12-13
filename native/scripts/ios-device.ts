import { readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { version } from '../../package.json';

export class VerificationError extends Error {}

export const root = resolve(import.meta.dir, '../..');
export const apple = resolve(root, 'native/src-tauri/gen/apple');

export function sole(directory: string, suffix: string) {
  const entries = readdirSync(directory).filter(name => name.endsWith(suffix));
  if (entries.length !== 1) throw new VerificationError('Expected exactly one matching release artifact');
  return resolve(directory, entries[0]);
}

export function run(...cmd: string[]) {
  const result = Bun.spawnSync(cmd, { stderr: 'pipe', stdout: 'pipe' });
  if (result.exitCode !== 0) throw new VerificationError('Release tool failed');
  return result.stdout.toString().trim();
}

export function plist(path: string) {
  return JSON.parse(run('plutil', '-convert', 'json', '-o', '-', path));
}

export function validateDevice(info: Record<string, unknown>, architectures: string, build: string) {
  const family = info.UIDeviceFamily;
  if (info.CFBundleIdentifier !== 'com.garconcloud.garcon' || info.CFBundleShortVersionString !== version
    || info.MinimumOSVersion !== '17.4' || info.CFBundleExecutable !== 'Garcon'
    || !Array.isArray(family) || !family.includes(1) || !family.includes(2)
    || JSON.stringify(info.CFBundleSupportedPlatforms) !== '["iPhoneOS"]'
    || !(Number(/^iphoneos(\d+)(?:\.\d+)*$/.exec(String(info.DTSDKName))?.[1]) >= 27)
    || architectures !== 'arm64' || !/platform\s+IOS\b/.test(build) || /platform\s+(?!IOS\b)\S/.test(build)) {
    throw new VerificationError('Invalid Garcon device bundle');
  }
}

export function deviceApp(directory: string) {
  const app = sole(directory, '.app');
  if (app !== resolve(directory, 'Garcon.app')) throw new VerificationError('Unexpected app');
  const executable = resolve(app, 'Garcon');
  const info = plist(resolve(app, 'Info.plist'));
  validateDevice(info, run('lipo', '-archs', executable), run('xcrun', 'vtool', '-show-build', executable));
  return { app, executable, info };
}

if (import.meta.main) deviceApp(resolve(sole(resolve(apple, 'build'), '.xcarchive'), 'Products/Applications'));
