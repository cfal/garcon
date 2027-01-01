import { lstatSync, readdirSync, realpathSync } from 'node:fs';
import { resolve } from 'node:path';
import { version } from '../../package.json';

export { version };

export class VerificationError extends Error {}

export const bundle = 'com.garconcode.garcon';
export const root = resolve(import.meta.dir, '../..');
export const apple = resolve(root, 'native/ios');

export function sole(directory: string, suffix: string) {
  const entries = readdirSync(directory).filter(name => name.endsWith(suffix));
  if (entries.length !== 1) throw new VerificationError('Expected exactly one matching release artifact');
  return resolve(directory, entries[0]);
}

export function run(...cmd: string[]) {
  const result = Bun.spawnSync(cmd, { stderr: 'pipe', stdout: 'pipe' });
  if (result.exitCode !== 0) throw new VerificationError(`${cmd[0]} failed`);
  return result.stdout.toString().trim();
}

export function plist(path: string) {
  return JSON.parse(run('plutil', '-convert', 'json', '-o', '-', path));
}

export function validateDevice(info: Record<string, unknown>, architectures: string, build: string) {
  const scene = info.UIApplicationSceneManifest as Record<string, unknown> | undefined;
  const family = info.UIDeviceFamily;
  if (info.CFBundleIdentifier !== bundle || info.CFBundleShortVersionString !== version
    || scene?.UIApplicationSupportsMultipleScenes !== true || Object.keys(scene).length !== 1
    || info.UIApplicationSupportsIndirectInputEvents !== true
    || info.MinimumOSVersion !== '17.4' || info.CFBundleExecutable !== 'Garcon'
    || info.ITSAppUsesNonExemptEncryption !== false
    || !Array.isArray(family) || !family.includes(1) || !family.includes(2)
    || JSON.stringify(info.CFBundleSupportedPlatforms) !== '["iPhoneOS"]'
    || !(Number(/^iphoneos(\d+)(?:\.\d+)*$/.exec(String(info.DTSDKName))?.[1]) >= 27)
    || architectures !== 'arm64' || !/platform\s+IOS\b/.test(build) || /platform\s+(?!IOS\b)\S/.test(build)) {
    throw new VerificationError('Invalid Garcon device bundle');
  }
}

export function validatePrivacyManifest(manifest: Record<string, unknown>) {
  const accessed = manifest.NSPrivacyAccessedAPITypes;
  const entry = Array.isArray(accessed) && accessed.length === 1 ? accessed[0] as Record<string, unknown> : undefined;
  if (manifest.NSPrivacyTracking !== false
    || JSON.stringify(manifest.NSPrivacyTrackingDomains) !== '[]'
    || JSON.stringify(manifest.NSPrivacyCollectedDataTypes) !== '[]'
    || entry?.NSPrivacyAccessedAPIType !== 'NSPrivacyAccessedAPICategoryFileTimestamp'
    || JSON.stringify(entry.NSPrivacyAccessedAPITypeReasons) !== '["C617.1"]') {
    throw new VerificationError('Invalid privacy manifest');
  }
}

export function checkCheckout() {
  const { RELEASE_BUILD_DIR, RELEASE_COMMIT: sha } = process.env;
  let checkout = '';
  try {
    if (RELEASE_BUILD_DIR) checkout = realpathSync(RELEASE_BUILD_DIR);
  } catch {}
  if (!checkout || checkout !== realpathSync(root) || !sha || !/^[\da-f]{40}$/.test(sha)
    || run('git', '-C', checkout, 'rev-parse', 'HEAD') !== sha) {
    throw new VerificationError('Invalid checkout');
  }
  return checkout;
}

export function validateCompiledIcons(manifest: unknown) {
  if (!Array.isArray(manifest)) throw new VerificationError('Invalid compiled AppIcon appearances');
  const entries = manifest.filter(entry => entry !== null && typeof entry === 'object'
    && (entry as Record<string, unknown>).Name === 'AppIcon') as Record<string, unknown>[];
  const has = (filename: string, appearance?: string) => entries.some(entry =>
    entry.RenditionName === filename && (appearance ? entry.Appearance === appearance : !entry.Appearance));
  if (!has('AppIcon-512@2x.png')
    || !has('AppIcon-Dark-512@2x.png', 'UIAppearanceDark')
    || !has('AppIcon-Tinted-512@2x.png', 'ISAppearanceTintable')) {
    throw new VerificationError('Invalid compiled AppIcon appearances');
  }
}

export function checkSymbols(binary: string, symbols: string) {
  const uuid = (value: string) => /^UUID: ([\da-f-]{36}) \(arm64\)/im.exec(value)?.[1].toLowerCase();
  if (!uuid(binary) || uuid(binary) !== uuid(symbols)) throw new VerificationError('Symbol UUID mismatch');
}

export function deviceArchive() {
  const archive = sole(resolve(apple, 'build'), '.xcarchive');
  const dwarf = resolve(archive, 'dSYMs/Garcon.app.dSYM/Contents/Resources/DWARF/Garcon');
  if (!lstatSync(dwarf, { throwIfNoEntry: false })?.isFile()) {
    throw new VerificationError('Missing Garcon dSYM DWARF binary');
  }
  const symbols = run('nm', dwarf);
  if (!/^[\da-f]+ t _\$s6Garcon/im.test(symbols)) throw new VerificationError('Missing Garcon symbols');
  if (/_?__rust_(alloc_zeroed|alloc_error_handler|alloc|dealloc|realloc)|_?rust_(begin_unwind|eh_personality|panic|oom)|garcon_native|tauri/i.test(symbols)
    || /(?:^|\s)__R\d*[BCIMNXY]|_ZN\S*17h[\da-f]{16}E/m.test(symbols)) {
    throw new VerificationError('Unexpected Rust or Tauri symbols');
  }
  checkSymbols(run('dwarfdump', '--uuid', resolve(archive, 'Products/Applications/Garcon.app/Garcon')), run('dwarfdump', '--uuid', dwarf));
  return archive;
}

export function deviceApp(directory: string) {
  const app = sole(directory, '.app');
  if (app !== resolve(directory, 'Garcon.app')) throw new VerificationError('Unexpected app');
  if (!lstatSync(resolve(app, 'bridge.js'), { throwIfNoEntry: false })?.isFile()) {
    throw new VerificationError('Missing native bridge');
  }
  const executable = resolve(app, 'Garcon');
  const info = plist(resolve(app, 'Info.plist'));
  if (!/\/GameController\.framework\/GameController(?:\s|$)/.test(run('otool', '-L', executable))) {
    throw new VerificationError('Missing GameController linkage');
  }
  validateDevice(info, run('lipo', '-archs', executable), run('xcrun', 'vtool', '-show-build', executable));
  const privacy = resolve(app, 'PrivacyInfo.xcprivacy');
  if (!lstatSync(privacy, { throwIfNoEntry: false })?.isFile()) {
    throw new VerificationError('Missing bundled privacy manifest');
  }
  validatePrivacyManifest(plist(privacy));
  const assets = resolve(app, 'Assets.car');
  if (!lstatSync(assets, { throwIfNoEntry: false })?.isFile()) {
    throw new VerificationError('Missing compiled icon catalog');
  }
  validateCompiledIcons(JSON.parse(run('xcrun', 'assetutil', '--info', assets)));
  return { app, executable, info };
}

if (import.meta.main) deviceApp(resolve(deviceArchive(), 'Products/Applications'));
