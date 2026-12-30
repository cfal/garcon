import { randomBytes, X509Certificate } from 'node:crypto';
import { existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { version } from '../../package.json';
import { apkSignerFingerprint } from './distribution.js';

const bundle = 'com.garconcode.garcon';
const outputs = resolve(import.meta.dir, '../src-tauri/gen/android/app/build/outputs');
type Metadata = { package: string; versionName: string; versionCode: string; targetSdkVersion: string; debuggable: boolean };
type Options = { unsigned?: boolean; expectedVersion: string; expectedVersionCode?: number; expectedCertSha256?: string };
type Run = (args: string[], env?: Record<string, string>) => Buffer;

export class AndroidReleaseError extends Error {}

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new AndroidReleaseError(message);
}

export function buildTool(name: string) {
  const home = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
  return home ? join(home, 'build-tools/37.0.0', name) : name;
}

export function artifact(kind: 'apk' | 'aab') {
  const dir = join(outputs, kind === 'apk' ? 'apk/universal/release' : 'bundle/universalRelease');
  const files = readdirSync(dir).filter(name => name.endsWith('.' + kind));
  check(files.length === 1, 'Expected one release ' + kind);
  return join(dir, files[0]!);
}

export function run(args: string[], env = {}) {
  try {
    const result = Bun.spawnSync(args, { env: { ...process.env, ...env }, stdout: 'pipe', stderr: 'pipe' });
    if (result.exitCode === 0) return result.stdout;
  } catch {}
  throw new AndroidReleaseError('Failed running ' + basename(args[0]!));
}

export const temporaryRoot = process.env.TMPDIR || (process.platform === 'linux' ? '/var/tmp' : tmpdir());

function scratch<T>(action: (dir: string) => T) {
  const dir = mkdtempSync(join(temporaryRoot, 'garcon-android-'));
  try { return action(dir); } finally { rmSync(dir, { recursive: true, force: true }); }
}

function fields(data: Buffer) {
  let offset = 0;
  function integer() {
    let value = 0;
    for (let shift = 0; shift <= 49 && offset < data.length; shift += 7) {
      const byte = data[offset++]!;
      value += (byte & 127) * 2 ** shift;
      if (byte < 128 && Number.isSafeInteger(value)) return value;
    }
    throw new AndroidReleaseError('Invalid manifest varint');
  }
  const bytes = new Map<number, Buffer[]>();
  const numbers = new Map<number, number>();
  while (offset < data.length) {
    const tag = integer();
    const id = Math.floor(tag / 8);
    const wire = tag % 8;
    check(id > 0 && [0, 1, 2, 5].includes(wire), 'Invalid protobuf tag');
    if (wire === 0) numbers.set(id, integer());
    else {
      const size = wire === 2 ? integer() : wire === 1 ? 8 : 4;
      check(size <= data.length - offset, 'Truncated manifest');
      if (!bytes.has(id)) bytes.set(id, []);
      bytes.get(id)!.push(data.subarray(offset, offset + size));
      offset += size;
    }
  }
  const all = (id: number) => bytes.get(id) ?? [];
  const first = (id: number) => all(id)[0];
  return { all, first, numbers, text: (id: number) => first(id)?.toString() ?? '' };
}

function element(node: Buffer, policy = false) {
  const data = fields(node).first(1);
  if (!data) return;
  const xml = fields(data);
  const attrs = new Map<string, string>();
  for (const entry of xml.all(4)) {
    const attr = fields(entry);
    const name = attr.text(2);
    if (attr.text(1) !== (policy || name === 'package' ? '' : 'http://schemas.android.com/apk/res/android')) continue;
    check(!attrs.has(name), 'Duplicate manifest attribute');
    let value = attr.text(3);
    const compiled = attr.first(6);
    if (compiled) {
      const item = fields(compiled);
      const prim = item.first(7);
      if (prim) {
        const n = fields(prim).numbers;
        value = n.has(8) ? String(n.get(8) !== 0) : String(n.get(6) ?? n.get(7));
      } else if (item.first(1)) {
        const id = fields(item.first(1)!).numbers.get(2);
        value = id ? '@0x' + id.toString(16) : '';
      } else if (item.first(2)) value = fields(item.first(2)!).text(1);
    }
    attrs.set(name, value);
  }
  return { name: xml.text(3), attrs, children: xml.all(5) };
}

export function decodeProtobufManifest(data: Uint8Array) {
  const root = element(Buffer.from(data));
  check(root?.name === 'manifest', 'Missing bundle manifest');
  const children = root.children.map(child => element(child));
  function attributes(name: string) {
    const matches = children.filter(child => child?.name === name);
    check(matches.length === 1, 'Expected one ' + name);
    return matches[0]!.attrs;
  }
  const app = attributes('application');
  return {
    package: root.attrs.get('package') ?? '', versionName: root.attrs.get('versionName') ?? '',
    versionCode: root.attrs.get('versionCode') ?? '', targetSdkVersion: attributes('uses-sdk').get('targetSdkVersion') ?? '',
    debuggable: app.has('debuggable') && app.get('debuggable') !== 'false',
    allowBackup: app.get('allowBackup') !== 'false', networkSecurityConfig: app.get('networkSecurityConfig'),
    dataExtractionRules: app.get('dataExtractionRules'),
  };
}

export function parseAapt2Badging(output: string): Metadata {
  const line = output.match(/^package: .*$/m)?.[0] ?? '';
  return {
    package: line.match(/\bname='([^']+)'/)?.[1] ?? '', versionName: line.match(/\bversionName='([^']+)'/)?.[1] ?? '',
    versionCode: line.match(/\bversionCode='(\d+)'/)?.[1] ?? '', targetSdkVersion: output.match(/^targetSdkVersion:'(\d+)'/m)?.[1] ?? '',
    debuggable: /^application-debuggable\b/m.test(output),
  };
}

function validate(meta: Metadata, options: Options) {
  check(meta.package === bundle && meta.versionName === options.expectedVersion && meta.targetSdkVersion === '37'
    && !meta.debuggable && /^\d+$/.test(meta.versionCode), 'Unexpected Android release metadata');
  if (options.expectedVersionCode !== undefined) check(meta.versionCode === String(options.expectedVersionCode), 'Wrong versionCode');
}

export function resolveNetworkSecurityConfigPath(xml: string, resources: string) {
  const id = xml.match(/\bnetworkSecurityConfig(?:\([^)]*\))?=@(0x[\da-f]+)/i)?.[1];
  check(id, 'Missing networkSecurityConfig');
  const block = resources.split(/(?=^[ \t]*resource 0x)/m).find(part => part.trimStart().toLowerCase().startsWith('resource ' + id.toLowerCase() + ' '));
  const paths = block?.match(/res\/[\w./-]+\.xml\b/g);
  check(paths?.length === 1, 'Ambiguous network policy path');
  return paths[0]!;
}

export function verifyNetworkSecurityConfigXml(xml: string) {
  const values = xml.match(/\bcleartextTrafficPermitted(?:\([^)]*\))?=(?:\(type 0x12\))?[^\s]+/g);
  check(/E: base-config\b/.test(xml) && values?.length === 1 && /=(?:true|"true"|\(type 0x12\)0xffffffff)$/i.test(values[0]!), 'Wrong cleartext policy');
  const sources = xml.match(/\bsrc(?:\([^)]*\))?=[^\s]+/g);
  check(/E: certificates\b/.test(xml) && sources?.length === 1 && sources[0]!.endsWith('="system"'), 'Unexpected trust anchors');
}

export function extractSinglePemCertSha256(output: string) {
  const blocks = output.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g);
  check(blocks?.length === 1, 'Expected one bundle certificate');
  return new X509Certificate(blocks[0]!).fingerprint256.replaceAll(':', '').toLowerCase();
}

export function resolveBundleResourcePath(resourcesPb: Uint8Array, resourceId: string): string {
  check(/^@0x[0-9a-f]{1,8}$/i.test(resourceId), 'Invalid bundle resource ID');
  const id = Number(resourceId.slice(1));
  function select(parent: ReturnType<typeof fields>, tag: number, expected: number) {
    const matches = parent.all(tag).map(fields).filter(record => {
      const wrapper = record.first(1);
      return wrapper && (fields(wrapper).numbers.get(1) ?? 0) === expected;
    });
    check(matches.length === 1, 'Missing or ambiguous bundle resource ID');
    return matches[0]!;
  }
  function single(parent: ReturnType<typeof fields>, tag: number) {
    const children = parent.all(tag);
    check(children.length === 1, 'Missing or ambiguous bundle resource value');
    return fields(children[0]!);
  }
  const pkg = select(fields(Buffer.from(resourcesPb)), 2, id >>> 24);
  const type = select(pkg, 3, (id >>> 16) & 255);
  const entry = select(type, 3, id & 0xffff);
  const config = single(entry, 6);
  const value = single(config, 2);
  const item = single(value, 4);
  const file = single(item, 5);
  const path = file.text(1);
  check(file.all(1).length === 1 && /^res\/(?:[\w-]+\/)*[\w-]+\.xml$/.test(path), 'Invalid bundle XML path');
  return path;
}

export function verifyBundleNetworkSecurity(data: Buffer) {
  function only(node: Buffer, name: string) {
    const config = element(node, true);
    check(config?.name === name, 'Unexpected bundle network policy at ' + name);
    const children = config.children.filter(child => fields(child).first(1));
    check(children.length === (name === 'certificates' ? 0 : 1), 'Unexpected bundle policy children');
    return { attrs: config.attrs, child: children[0]! };
  }
  const root = only(data, 'network-security-config');
  const base = only(root.child, 'base-config');
  check(base.attrs.get('cleartextTrafficPermitted') === 'true', 'Wrong bundle cleartext policy');
  const anchors = only(base.child, 'trust-anchors');
  check(only(anchors.child, 'certificates').attrs.get('src') === 'system', 'Unexpected bundle trust anchor');
}

export function verifyElf16kAlignment(output: string) {
  const loads = output.split(/\r?\n/).filter(line => /^\s*LOAD\b/.test(line));
  check(loads.length && loads.every(line => {
    const align = line.trim().split(/\s+/).at(-1)!;
    return /^0x[0-9a-f]+$/i.test(align) && Number(align) >= 0x4000;
  }), 'Expected ELF LOAD alignment of at least 16 KB');
}

function readelf() {
  if (process.env.NDK_HOME === undefined) return 'llvm-readelf';
  const dir = join(process.env.NDK_HOME, 'toolchains/llvm/prebuilt');
  const tools = existsSync(dir) ? readdirSync(dir).map(host => join(dir, host, 'bin/llvm-readelf')).filter(path => existsSync(path)) : [];
  check(tools.length === 1, 'Expected llvm-readelf in NDK_HOME');
  return tools[0]!;
}

function libraries(path: string, prefix: string, exec: Run) {
  const names = exec(['unzip', '-Z1', path]).toString().split(/\r?\n/);
  const tool = readelf();
  scratch(dir => {
    for (const abi of ['arm64-v8a', 'x86_64']) {
      const entry = prefix + 'lib/' + abi + '/libgarcon_native.so';
      check(names.filter(name => name === entry).length === 1, 'Expected one native library for ' + abi);
      const file = join(dir, abi + '.so');
      writeFileSync(file, exec(['unzip', '-p', path, entry]));
      verifyElf16kAlignment(exec([tool, '-lW', file]).toString());
    }
  });
  return names;
}

function verifyDex(apk: string, entries: string[], exec: Run) {
  const tool = buildTool('dexdump');
  const classes = scratch(dir => entries.filter(name => /^classes\d*\.dex$/.test(name)).flatMap(name => {
    const file = join(dir, name);
    writeFileSync(file, exec(['unzip', '-p', apk, name]));
    return exec([tool, file]).toString().split(/Class descriptor\s*:\s*/);
  }));
  verifyJniClasses(classes);
}

export function verifyJniClasses(classes: string[]) {
  function verify(name: string, methods: Record<string, string>) {
    const body = classes.find(text => text.startsWith("'Lcom/garconcode/garcon/" + name + ";'"));
    check(body, 'Missing JNI class ' + name);
    const found = new Set(Array.from(body.matchAll(/^\s*name\s*:\s*'([^']+)'\s+type\s*:\s*'([^']+)'/gm),
      match => match[1]! + match[2]!));
    for (const [method, descriptor] of Object.entries(methods)) {
      check(found.has(method + descriptor), 'Missing JNI method ' + name + '.' + method + descriptor);
    }
  }
  verify('MainActivity', {
    loadUrlOnUi: '(JLjava/lang/String;)V', reloadOnUi: '(JLjava/lang/String;)V',
    stopLoadingOnUi: '(J)V', emitChooserUpdateOnUi: '(J)V',
    showExternalLinkDialogOnUi: '(JLjava/lang/String;JJJ)V', requestLocalNetworkPermissionOnUi: '(JLjava/lang/String;JJ)V',
  });
  verify('GarconAndroidBridge', {
    attach: '(Lcom/garconcode/garcon/MainActivity;JZ)Ljava/lang/String;',
    route: '(JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;JJJ)I',
  });
}

function signer(actual: string, options: Options) {
  check(/^[a-f0-9]{64}$/.test(actual) && actual === options.expectedCertSha256?.toLowerCase(), 'Wrong Android signer');
  return actual;
}

export function verifyApk(apk: string, options: Options, exec: Run = run) {
  const dump = (type: string, ...args: string[]) => exec([buildTool('aapt2'), 'dump', type, apk, ...args]).toString();
  validate(parseAapt2Badging(dump('badging')), options);
  const xml = dump('xmltree', '--file', 'AndroidManifest.xml');
  check(/\ballowBackup(?:\([^)]*\))?=(?:false|\(type 0x12\)0x0)\b/.test(xml)
    && /\bdataExtractionRules(?:\([^)]*\))?=@0x[\da-f]+/i.test(xml), 'Missing backup protection');
  verifyNetworkSecurityConfigXml(dump('xmltree', '--file', resolveNetworkSecurityConfigPath(xml, dump('resources'))));
  verifyDex(apk, libraries(apk, '', exec), exec);
  if (options.unsigned) return;
  exec([buildTool('zipalign'), '-c', '-P', '16', '4', apk]);
  return signer(apkSignerFingerprint(exec([buildTool('apksigner'), 'verify', '--verbose', '--print-certs', apk]).toString()), options);
}

function verifyBundleSignature(aab: string, options: Options, exec: Run) {
  const output = exec(['keytool', '-printcert', '-rfc', '-jarfile', aab]).toString();
  const fingerprint = signer(extractSinglePemCertSha256(output), options);
  scratch(dir => {
    const store = join(dir, 'trust.p12');
    const cert = join(dir, 'signer.pem');
    writeFileSync(cert, output.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/)![0]);
    const env = { TRUST_PASSWORD: randomBytes(24).toString('hex') };
    exec(['keytool', '-importcert', '-noprompt', '-storetype', 'PKCS12', '-keystore', store, '-storepass:env', 'TRUST_PASSWORD', '-file', cert], env);
    exec(['jarsigner', '-verify', '-strict', '-keystore', store, '-storepass:env', 'TRUST_PASSWORD', aab], env);
  });
  return fingerprint;
}

export function verifyAab(aab: string, options: Options, exec: Run = run) {
  const fingerprint = options.unsigned ? undefined : verifyBundleSignature(aab, options, exec);
  const meta = decodeProtobufManifest(exec(['unzip', '-p', aab, 'base/manifest/AndroidManifest.xml']));
  validate(meta, options);
  check(!meta.allowBackup && meta.networkSecurityConfig, 'Unsafe bundle policy');
  check(meta.dataExtractionRules?.startsWith('@'), 'Missing bundle data extraction rules');
  const table = exec(['unzip', '-p', aab, 'base/resources.pb']);
  const path = resolveBundleResourcePath(table, meta.networkSecurityConfig);
  verifyBundleNetworkSecurity(exec(['unzip', '-p', aab, 'base/' + path]));
  libraries(aab, 'base/', exec);
  return fingerprint;
}

export function verifyAndroidRelease(options: Options & { apk: string; aab?: string }, exec: Run = run) {
  check(options.unsigned || (options.aab && options.expectedVersionCode !== undefined), 'Invalid verification mode');
  const fingerprint = verifyApk(options.apk, options, exec);
  if (options.aab) verifyAab(options.aab, options, exec);
  return fingerprint;
}

if (import.meta.main) {
  const { values } = parseArgs({ options: {
    unsigned: { type: 'boolean' }, 'include-aab': { type: 'boolean' }, apk: { type: 'string' }, aab: { type: 'string' },
    'expected-version': { type: 'string' }, 'expected-version-code': { type: 'string' }, 'expected-cert-sha256': { type: 'string' },
  } });
  verifyAndroidRelease({ apk: values.apk ?? artifact('apk'), aab: values.aab ?? (values['include-aab'] ? artifact('aab') : undefined),
    unsigned: values.unsigned,
    expectedVersion: values['expected-version'] ?? version, expectedCertSha256: values['expected-cert-sha256'],
    expectedVersionCode: values['expected-version-code'] === undefined ? undefined : Number(values['expected-version-code']) });
}
