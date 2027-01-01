import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { version } from '../../package.json';

const bundle = 'com.garconcode.garcon';
const outputs = resolve(import.meta.dir, '../android/app/build/outputs');
type Metadata = { package: string; versionName: string; versionCode: string; minSdkVersion: string; targetSdkVersion: string; debuggable: boolean };
type Options = { expectedVersion: string; expectedVersionCode: number };
type Run = (args: string[]) => Buffer;

export class AndroidReleaseError extends Error {}

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new AndroidReleaseError(message);
}

export function buildTool(name: string) {
  const home = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
  return home ? join(home, 'build-tools/37.0.0', name) : name;
}

export function artifact(kind: 'apk' | 'aab') {
  const dir = join(outputs, kind === 'apk' ? 'apk/release' : 'bundle/release');
  const files = readdirSync(dir).filter(name => name.endsWith('.' + kind));
  check(files.length === 1, 'Expected one release ' + kind);
  return join(dir, files[0]!);
}

export function run(args: string[]) {
  try {
    const result = Bun.spawnSync(args, { stdout: 'pipe', stderr: 'pipe' });
    if (result.exitCode === 0) return result.stdout;
  } catch {}
  throw new AndroidReleaseError('Failed running ' + basename(args[0]!));
}

export const temporaryRoot = process.env.TMPDIR || (process.platform === 'linux' ? '/var/tmp' : tmpdir());

export function scratch<T>(action: (dir: string) => Promise<T>): Promise<T>;
export function scratch<T>(action: (dir: string) => T): T;
export function scratch<T>(action: (dir: string) => T | Promise<T>): T | Promise<T> {
  const dir = mkdtempSync(join(temporaryRoot, 'garcon-android-'));
  let deferred = false;
  try {
    const result = action(dir);
    if (result instanceof Promise) {
      deferred = true;
      return result.finally(() => rmSync(dir, { recursive: true, force: true }));
    }
    return result;
  } finally {
    if (!deferred) rmSync(dir, { recursive: true, force: true });
  }
}

export function parseAapt2Badging(output: string): Metadata {
  const line = output.match(/^package: .*$/m)?.[0] ?? '';
  return {
    package: line.match(/\bname='([^']+)'/)?.[1] ?? '', versionName: line.match(/\bversionName='([^']+)'/)?.[1] ?? '',
    versionCode: line.match(/\bversionCode='(\d+)'/)?.[1] ?? '', minSdkVersion: output.match(/^minSdkVersion:'(\d+)'/m)?.[1] ?? '',
    targetSdkVersion: output.match(/^targetSdkVersion:'(\d+)'/m)?.[1] ?? '',
    debuggable: /^application-debuggable\b/m.test(output),
  };
}

function validate(meta: Metadata, options: Options) {
  check(meta.package === bundle && meta.versionName === options.expectedVersion && meta.minSdkVersion === '24'
    && meta.targetSdkVersion === '37' && !meta.debuggable && /^\d+$/.test(meta.versionCode), 'Unexpected Android release metadata');
  check(meta.versionCode === String(options.expectedVersionCode), 'Wrong versionCode');
}

export function resolveXmlResourcePath(application: ReadonlyMap<string, string>, resources: string, attribute: string) {
  const reference = application.get(attribute)?.match(/^@(0x[\da-f]+|xml\/[\w-]+)$/i)?.[1];
  check(reference, 'Missing ' + attribute);
  const block = resources.split(/(?=^[ \t]*resource 0x)/m).find(part => {
    const header = part.trimStart().match(/^resource (0x[\da-f]+) ([\w/-]+)/i);
    return reference.startsWith('0x') ? header?.[1]?.toLowerCase() === reference.toLowerCase() : header?.[2] === reference;
  });
  const paths = block?.match(/res\/[\w./-]+\.xml\b/g);
  check(paths?.length === 1, 'Ambiguous XML resource path for ' + attribute);
  return paths[0]!;
}

const extractionDomains = ['root', 'file', 'database', 'sharedpref', 'external',
  'device_root', 'device_file', 'device_database', 'device_sharedpref'];
const expectedNetworkPolicy = [
  'E: network-security-config',
  'E: network-security-config/base-config', 'A: network-security-config/base-config cleartextTrafficPermitted=true',
  'E: network-security-config/base-config/trust-anchors',
  'E: network-security-config/base-config/trust-anchors/certificates',
  'A: network-security-config/base-config/trust-anchors/certificates src="system"',
];
const expectedExtractionRules = [
  'E: data-extraction-rules',
  ...['cloud-backup', 'device-transfer'].flatMap(section => [
    'E: data-extraction-rules/' + section,
    ...extractionDomains.flatMap(domain => [
      `E: data-extraction-rules/${section}/exclude`,
      `A: data-extraction-rules/${section}/exclude domain="${domain}"`,
      `A: data-extraction-rules/${section}/exclude path="."`,
    ]),
  ]),
];

function normalizedElements(xml: string) {
  const normalized = [];
  const attributes = [];
  const parents: { indent: number; path: string }[] = [];
  const flushAttributes = () => {
    normalized.push(...attributes.sort());
    attributes.length = 0;
  };
  for (const line of xml.split(/\r?\n/)) {
    const element = line.match(/^(\s*)E: ([\w:-]+)\b/);
    if (element) {
      flushAttributes();
      const indent = element[1]!.length;
      while (parents.length && indent <= parents.at(-1)!.indent) parents.pop();
      const path = (parents.at(-1)?.path ? parents.at(-1)!.path + '/' : '') + element[2];
      parents.push({ indent, path });
      normalized.push('E: ' + path);
    }
    const attribute = line.match(/^\s*A: (.+?)(?:\([^)]*\))?=(.*)$/);
    if (attribute) {
      const value = attribute[2]!.replace(/ \(Raw: .*\)$/, '');
      attributes.push(`A: ${parents.at(-1)?.path ?? ''} ${attribute[1]}=${value}`);
    }
  }
  flushAttributes();
  return normalized;
}

export function applicationAttributes(xml: string) {
  const attributes = new Map<string, string>();
  const androidNamespace = 'http://schemas.android.com/apk/res/android:';
  for (const line of normalizedElements(xml)) {
    const attribute = line.match(/^A: manifest\/application (\S+)=(.*)$/);
    if (!attribute) continue;
    const raw = attribute[1]!;
    const name = raw.startsWith(androidNamespace) ? raw.slice(androidNamespace.length)
      : raw.startsWith('android:') ? raw.slice('android:'.length) : null;
    check(name !== null, 'Application attribute requires the Android namespace');
    attributes.set(name, attribute[2]!);
  }
  return attributes;
}

function verifyPolicy(xml: string, expected: string[], name: string) {
  const actual = normalizedElements(xml);
  check(actual.length === expected.length && actual.every((line, index) => line === expected[index]), 'Unexpected ' + name);
}

const allowedPermissions = ['android.permission.INTERNET', 'android.permission.ACCESS_LOCAL_NETWORK',
  bundle + '.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION'];

function verifyPermissions(names: string[]) {
  check(names.length === allowedPermissions.length && allowedPermissions.every(name => names.includes(name)),
    'Unexpected Android permissions');
}

export function verifyNoNativeCode(names: string[], format: 'apk' | 'aab' = 'apk') {
  const prefix = format === 'aab' ? 'base/' : '';
  const allowed = new Set(['arm64-v8a', 'armeabi-v7a', 'x86', 'x86_64']
    .map(abi => `${prefix}lib/${abi}/libandroidx.graphics.path.so`));
  check(names.some(Boolean) && !names.some(name => /\.so$/i.test(name) && !allowed.has(name)),
    'Unexpected native code or empty archive');
}

export function verifySingleManifest(names: string[], format: 'apk' | 'aab' = 'apk') {
  const expected = format === 'aab' ? 'base/manifest/AndroidManifest.xml' : 'AndroidManifest.xml';
  const manifests = names.filter(name => name === 'AndroidManifest.xml' || name.endsWith('/AndroidManifest.xml'));
  check(manifests.length === 1 && manifests[0] === expected, 'Expected exactly one AndroidManifest.xml');
}

export function verifyPayload(names: string[], format: 'apk' | 'aab' = 'apk') {
  const required = format === 'aab' ? ['base/dex/classes.dex', 'base/assets/bridge.js']
    : ['classes.dex', 'assets/bridge.js'];
  check(required.every(name => names.includes(name)), 'Missing Android code or bridge script');
}

function verifyPackage(apk: string, options: Options, exec: Run) {
  const dump = (type: string, ...args: string[]) => exec([buildTool('aapt2'), 'dump', type, apk, ...args]).toString();
  const badging = dump('badging');
  validate(parseAapt2Badging(badging), options);
  verifyPermissions(badging.split(/\r?\n/).filter(line => /^uses-permission\b/.test(line))
    .map(line => line.match(/\bname='([^']+)'/)?.[1] ?? ''));
  const manifest = dump('xmltree', '--file', 'AndroidManifest.xml');
  const application = applicationAttributes(manifest);
  check(application.get('allowBackup') === 'false' && application.get('fullBackupContent') === 'false', 'Missing backup protection');
  const resources = dump('resources');
  const network = resolveXmlResourcePath(application, resources, 'networkSecurityConfig');
  const extraction = resolveXmlResourcePath(application, resources, 'dataExtractionRules');
  verifyPolicy(dump('xmltree', '--file', network), expectedNetworkPolicy, 'network security policy');
  verifyPolicy(dump('xmltree', '--file', extraction), expectedExtractionRules, 'data extraction rules');
}

function verifyAab(aab: string, options: Options, exec: Run) {
  scratch(dir => {
    const unpacked = join(dir, 'unpacked');
    const repacked = join(dir, 'base.apk');
    exec(['unzip', '-q', aab, 'base/manifest/AndroidManifest.xml', 'base/resources.pb', 'base/res/*', '-d', unpacked]);
    exec(['jar', '--create', '--no-manifest', '--file', repacked,
      '-C', join(unpacked, 'base', 'manifest'), 'AndroidManifest.xml',
      '-C', join(unpacked, 'base'), 'resources.pb',
      '-C', join(unpacked, 'base'), 'res']);
    verifyPackage(repacked, options, exec);
  });
  const entries = exec(['unzip', '-Z1', aab]).toString().split(/\r?\n/);
  verifyNoNativeCode(entries, 'aab');
  verifySingleManifest(entries, 'aab');
  verifyPayload(entries, 'aab');
}

export function verifyAndroidRelease(options: Options & { apk: string; aab: string }, exec: Run = run) {
  check(options.apk && options.aab && Number.isInteger(options.expectedVersionCode), 'Invalid verification mode');
  verifyPackage(options.apk, options, exec);
  const entries = exec(['unzip', '-Z1', options.apk]).toString().split(/\r?\n/);
  verifyNoNativeCode(entries);
  verifySingleManifest(entries);
  verifyPayload(entries);
  verifyAab(options.aab, options, exec);
}

if (import.meta.main) {
  check(Bun.argv.length === 2, 'Expected no arguments');
  verifyAndroidRelease({ apk: artifact('apk'), aab: artifact('aab'), expectedVersion: version, expectedVersionCode: 1 });
}
