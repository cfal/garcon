import { expect, test } from 'bun:test';
import { createHash, generateKeyPairSync } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { patchManifest, prepareAndroidProject } from '../scripts/android-prepare.js';
import { apksignerArgs, buildArguments, options, signingInputs } from '../scripts/android-release';
import { decodeProtobufManifest, extractSinglePemCertSha256, parseAapt2Badging, resolveBundleResourcePath, resolveNetworkSecurityConfigPath,
  verifyAndroidRelease, verifyBundleNetworkSecurity, verifyElf16kAlignment, verifyJniClasses, verifyNetworkSecurityConfigXml } from '../scripts/verify-android-release';

const bundle = 'com.garconcode.garcon';
const changes = 'orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode';
const manifest = '<manifest><application android:allowBackup="true"><activity android:name=".MainActivity" android:configChanges="' + changes + '"/></application></manifest>';

async function fixture(action) {
  const dir = mkdtempSync(join(tmpdir(), 'android-test-'));
  try { await action(dir); } finally { rmSync(dir, { recursive: true, force: true }); }
}

test('overlay is repeatable and fails on activity and Gradle drift', () => fixture(async dir => {
  const app = join(dir, 'app');
  const overlay = join(dir, 'overlay');
  const xml = join(app, 'src/main/AndroidManifest.xml');
  mkdirSync(dirname(xml), { recursive: true });
  writeFileSync(xml, manifest);
  const gradle = 'id("com.android.application")\nnamespace = "' + bundle + '"\ncompileSdk = 37\ntargetSdk = 37';
  const path = join(app, 'build.gradle.kts');
  const files = ['src/MainActivity.kt', 'src/GarconWebViewClient.kt', 'src/GarconAndroidBridge.kt',
    'res/xml/network_security_config.xml', 'res/xml/data_extraction_rules.xml', 'garcon-proguard.pro'];
  for (const file of files) {
    mkdirSync(dirname(join(overlay, file)), { recursive: true });
    writeFileSync(join(overlay, file), file);
  }
  for (const anchor of gradle.split('\n')) {
    writeFileSync(path, gradle.replace(anchor, ''));
    await expect(prepareAndroidProject(app, overlay)).rejects.toThrow('Gradle');
  }
  writeFileSync(path, gradle);
  await prepareAndroidProject(app, overlay);
  await prepareAndroidProject(app, overlay);
  const result = readFileSync(xml, 'utf8');
  expect(result).toEqual(patchManifest(manifest));
  for (const marker of ['ACCESS_LOCAL_NETWORK', 'allowBackup="false"', '@xml/data_extraction_rules', '@xml/network_security_config', 'adjustResize']) {
    expect(result.split(marker)).toHaveLength(2);
  }
  for (const value of changes.split('|')) expect(() => patchManifest(manifest.replace(value, ''))).toThrow();
  for (const file of files) {
    const target = file.startsWith('src/') ? 'src/main/java/com/garconcode/garcon/' + basename(file)
      : file.startsWith('res/') ? 'src/main/' + file : file;
    expect(readFileSync(join(app, target), 'utf8')).toBe(file);
  }
}));

test('operator requires one approved version code and builds both formats together', () => {
  const args = ['--sha', 'a'.repeat(40), '--output', 'out', '--version-code'];
  for (const code of ['0', '-1', '1.2', '01', '2100000001']) expect(() => options([...args, code])).toThrow();
  for (const code of ['1', '2100000000']) {
    const build = buildArguments(options([...args, code]).versionCode);
    expect(build).toContain('--apk');
    expect(build).toContain('--aab');
    expect(JSON.parse(build.at(-1)).bundle.android.versionCode).toBe(Number(code));
  }
});

test.skipIf(process.platform === 'win32')('operator refuses partial, empty, multiline and invalid signing inputs', () => fixture(dir => {
  const file = join(dir, 'input');
  const env = { ANDROID_KEYSTORE_FILE: file, ANDROID_KEY_ALIAS: 'example', ANDROID_STORE_PASSWORD_FILE: file,
    ANDROID_KEY_PASSWORD_FILE: file, ANDROID_SIGNING_CERT_SHA256: 'a'.repeat(64) };
  for (const data of ['', '\r\n', 'one\ntwo']) {
    writeFileSync(file, data, { mode: 0o600 });
    expect(() => signingInputs(env)).toThrow();
  }
  writeFileSync(file, ' synthetic \r\n');
  expect(signingInputs(env).alias).toBe('example');
  for (const name of Object.keys(env)) {
    for (const value of [undefined, '']) expect(() => signingInputs({ ...env, [name]: value })).toThrow();
  }
  expect(() => signingInputs({ ...env, ANDROID_SIGNING_CERT_SHA256: 'x'.repeat(64) })).toThrow();
  expect(() => signingInputs({ ...env, ANDROID_KEYSTORE_FILE: dir })).toThrow();
}));

function varint(n) {
  return n < 128 ? [n] : [(n & 127) | 128, ...varint(n >>> 7)];
}

function field(id, value) {
  if (typeof value === 'number') return [id * 8, ...varint(value)];
  const data = typeof value === 'string' ? Buffer.from(value) : value;
  return [id * 8 + 2, ...varint(data.length), ...data];
}

function attributeValue(value) {
  if (typeof value === 'string') return field(3, value);
  if (typeof value === 'object') return field(6, field(1, field(2, value.ref)));
  return field(6, field(7, field(typeof value === 'boolean' ? 8 : 6, Number(value))));
}

function node(name, attrs, children = []) {
  const attributes = Object.entries(attrs).flatMap(([key, value]) => field(4, [
    ...field(1, ['package', 'cleartextTrafficPermitted', 'src'].includes(key) ? '' : 'http://schemas.android.com/apk/res/android'), ...field(2, key),
    ...attributeValue(value),
  ]));
  return field(1, [...field(3, name), ...attributes, ...children.flatMap(child => field(5, child))]);
}

function proto(overrides = {}) {
  return Buffer.from(node('manifest', { package: bundle, versionName: '1.2.3', versionCode: 501 }, [
    node('uses-sdk', { targetSdkVersion: 37 }), node('application', { allowBackup: false, networkSecurityConfig: { ref: 0x7f120003 }, dataExtractionRules: { ref: 0x7f120002 }, ...overrides }),
  ]));
}

const badging = "package: name='" + bundle + "' versionCode='501' versionName='1.2.3'\ntargetSdkVersion:'37'";
const xml = 'A: android:allowBackup(0x01)=(type 0x12)0x0\nA: android:dataExtractionRules=@0x7f02\nA: android:networkSecurityConfig(0x02)=@0x7f01';
const resources = 'resource 0x7f01 xml/config\n () (file) res/q.xml type=XML\nresource 0x7f02 xml/other\n () (file) res/w.xml';
const policy = 'E: base-config\n A: cleartextTrafficPermitted=(type 0x12)0xffffffff\n E: certificates\n A: src="system"';
const expected = { package: bundle, versionName: '1.2.3', versionCode: '501', targetSdkVersion: '37', debuggable: false };

test('protobuf, R8 paths and SDK dumps validate policy independently', () => {
  expect(decodeProtobufManifest(proto())).toMatchObject({ ...expected, allowBackup: false, networkSecurityConfig: '@0x7f120003' });
  expect(decodeProtobufManifest(proto({ debuggable: true })).debuggable).toBe(true);
  expect(() => decodeProtobufManifest(proto().subarray(0, -1))).toThrow();
  expect(parseAapt2Badging(badging)).toEqual(expected);
  expect(resolveNetworkSecurityConfigPath(xml, resources)).toBe('res/q.xml');
  expect(() => resolveNetworkSecurityConfigPath(xml, resources.replace('0x7f01', '0x7f11'))).toThrow();
  verifyNetworkSecurityConfigXml(policy);
  verifyNetworkSecurityConfigXml(policy.replace('(type 0x12)0xffffffff', '"true"'));
  for (const wrong of [policy.replace('system', 'user'), policy.replace('0xffffffff', '0x0'), policy + '\n A: src="user"']) {
    expect(() => verifyNetworkSecurityConfigXml(wrong)).toThrow();
  }
});

const optionsBase = { apk: 'test.apk', expectedVersion: '1.2.3', expectedVersionCode: 501 };

test('apksigner reads a shared password file once and distinct files separately', () => {
  const args = { keystore: 'store', alias: 'example', store: 'first', key: 'first', input: 'aligned', out: 'signed' };
  const shared = apksignerArgs(args);
  expect(shared).not.toContain('--key-pass');
  expect(shared.filter(value => value === 'file:first')).toHaveLength(1);
  const separate = apksignerArgs({ ...args, key: 'second' });
  expect(separate.slice(separate.indexOf('--ks-pass'), separate.indexOf('--out')))
    .toEqual(['--ks-pass', 'file:first', '--key-pass', 'file:second']);
});

const loads = '  LOAD 0x0 0x0 0x0 0x123 0x123 R E 0x4000\n  LOAD 0x0 0x0 0x0 0x123 0x123 RW 0x10000';

test('every ELF load segment requires at least 16 KB alignment', () => {
  verifyElf16kAlignment(loads);
  for (const invalid of ['', 'NOTE 0x4000', loads.replace('0x10000', '0x1000'), 'LOAD invalid']) {
    expect(() => verifyElf16kAlignment(invalid)).toThrow('alignment');
  }
});

function network(cleartext = 'true', sources = ['system']) {
  return Buffer.from(node('network-security-config', {}, [
    node('base-config', { cleartextTrafficPermitted: cleartext }, [
      node('trust-anchors', {}, sources.map(src => node('certificates', { src }))),
    ]),
  ]));
}

test('bundle permits LAN cleartext with system trust only', () => {
  verifyBundleNetworkSecurity(network());
  for (const xml of [network('false'), network('true', []), network('true', ['user']), network('true', ['system', 'user'])]) {
    expect(() => verifyBundleNetworkSecurity(xml)).toThrow();
  }
});

function resourceTable(paths, entryId = 3) {
  const configs = paths.flatMap(path => {
    const file = field(5, field(1, path));
    return field(6, field(2, field(4, file)));
  });
  const entry = field(3, [...field(1, entryId ? field(1, entryId) : []), ...configs]);
  const type = field(3, [...field(1, field(1, 0x12)), ...entry]);
  return Buffer.from(field(2, [...field(1, field(1, 0x7f)), ...type]));
}

test('bundle policy lookup follows package, type and entry IDs to exactly one XML file', () => {
  const id = '@0x7f120003';
  for (const path of ['res/q.xml', 'res/xml/network_security_config.xml']) {
    expect(resolveBundleResourcePath(resourceTable([path]), id)).toBe(path);
    expect(resolveBundleResourcePath(resourceTable([path], 0), '@0x7f120000')).toBe(path);
  }
  for (const missing of ['@0x7e120003', '@0x7f130003', '@0x7f120004', '@xml/config']) {
    expect(() => resolveBundleResourcePath(resourceTable(['res/q.xml']), missing)).toThrow();
  }
  for (const paths of [[], ['res/q.xml', 'res/q.xml'], ['res/a.xml', 'res/b.xml'], ['res/../bad.xml'], ['res/q.png']]) {
    expect(() => resolveBundleResourcePath(resourceTable(paths), id)).toThrow();
  }
});

const dex = [
  "Class descriptor : 'Lcom/garconcode/garcon/GarconAndroidBridge;'",
  "name : 'attach'\n type : '(Lcom/garconcode/garcon/MainActivity;JZ)Ljava/lang/String;'",
  "name : 'route'\n type : '(JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;JJJ)I'",
  "Class descriptor : 'Lcom/garconcode/garcon/MainActivity;'",
  "name : 'loadUrlOnUi'\n type : '(JLjava/lang/String;)V'",
  "name : 'reloadOnUi'\n type : '(JLjava/lang/String;)V'",
  "name : 'stopLoadingOnUi'\n type : '(J)V'",
  "name : 'emitChooserUpdateOnUi'\n type : '(J)V'",
  "name : 'showExternalLinkDialogOnUi'\n type : '(JLjava/lang/String;JJJ)V'",
  "name : 'requestLocalNetworkPermissionOnUi'\n type : '(JLjava/lang/String;JJ)V'",
];

test('R8 must keep the bridge and all JNI entry points on MainActivity', () => {
  const classes = dex.join('\n').split(/Class descriptor\s*:\s*/);
  verifyJniClasses(classes);
  const methods = dex.filter(line => line.startsWith('name :'));
  expect(methods).toHaveLength(8);
  for (const method of methods) {
    for (const invalid of [method.replace(/name : '[^']+'/, "name : 'renamed'"), method.replace(/type : '[^']+'/, "type : '()V'")]) {
      expect(() => verifyJniClasses(classes.map(text => text.replace(method, invalid)))).toThrow('Missing JNI method');
    }
  }
  expect(() => verifyJniClasses(classes.slice(2))).toThrow('Missing JNI class');
});

function commands(overrides = {}, calls = []) {
  const libs = ['arm64-v8a', 'x86_64'].map(abi => 'lib/' + abi + '/libgarcon_native.so');
  let bundleLibrary = false;
  return args => {
    calls.push(args);
    const tool = basename(args[0]);
    if (tool === 'aapt2') return Buffer.from(overrides[args[2]] ?? ({ badging, resources, xmltree: args.at(-1) === 'res/q.xml' ? policy : xml })[args[2]]);
    if (tool === 'unzip' && args[1] === '-Z1') return Buffer.from(overrides.entries ?? [...libs.map(lib => args[2].endsWith('.aab') ? 'base/' + lib : lib), 'classes.dex'].join('\n'));
    if (tool === 'unzip' && args.at(-1) === 'base/resources.pb') return resourceTable(['res/q.xml']);
    if (tool === 'unzip' && args.at(-1) === 'base/res/q.xml') return overrides.network ?? network();
    if (tool === 'unzip' && args.at(-1).endsWith('.so')) bundleLibrary = args[2].endsWith('.aab');
    if (tool === 'unzip') return overrides.proto ?? proto();
    if (tool === 'llvm-readelf') return Buffer.from((bundleLibrary && overrides.bundleLoads) || overrides.loads || loads);
    if (tool === 'dexdump' && overrides.missingDexdump) throw new Error('Missing dexdump');
    if (tool === 'dexdump') return Buffer.from(dex.join('\n'));
    if (tool === 'apksigner') return Buffer.from('Number of signers: 1\nV3.0 Signer: certificate SHA-256 digest: ' + overrides.digest);
    if (args[1] === '-printcert') return Buffer.from(overrides.pem);
    return Buffer.alloc(0);
  };
}

test('unsigned gate rejects debug, wrong identity, version, SDK, backup and missing ABI', () => {
  const verify = data => verifyAndroidRelease({ ...optionsBase, unsigned: true }, commands(data));
  verify({});
  expect(() => verify({ missingDexdump: true })).toThrow('Missing dexdump');
  expect(() => verify({ loads: 'LOAD 0x1000' })).toThrow('alignment');
  for (const value of [badging + '\napplication-debuggable', badging.replace(bundle, 'other'), badging.replace('37', '36'),
    badging.replace('501', '502'), badging.replace('1.2.3', '1.2.4')]) expect(() => verify({ badging: value })).toThrow();
  expect(() => verify({ entries: '' })).toThrow();
  expect(() => verify({ xmltree: xml.replace(')0x0', ')0x1') })).toThrow();
});

test('unsigned bundle still validates the manifest, resolved policy and both ELF libraries', () => {
  const args = { ...optionsBase, unsigned: true, aab: 'test.aab' };
  const calls = [];
  expect(verifyAndroidRelease(args, commands({}, calls))).toBeUndefined();
  expect(calls.some(call => ['keytool', 'jarsigner', 'apksigner'].includes(basename(call[0])))).toBe(false);
  expect(calls).toContainEqual(['unzip', '-p', 'test.aab', 'base/res/q.xml']);
  expect(calls.filter(call => call.includes('-lW'))).toHaveLength(4);
  for (const [patch, reason] of [
    [{ proto: proto({ debuggable: true }) }, 'metadata'],
    [{ proto: proto({ allowBackup: true }) }, 'bundle policy'],
    [{ proto: proto({ dataExtractionRules: '' }) }, 'data extraction'],
    [{ proto: proto({ networkSecurityConfig: { ref: 0x7f120004 } }) }, 'resource ID'],
    [{ network: network('false') }, 'cleartext'],
    [{ bundleLoads: 'LOAD 0x1000' }, 'alignment'],
  ]) expect(() => verifyAndroidRelease(args, commands(patch))).toThrow(reason);
});

test('signed verification requires both formats and a version code before tool execution', () => {
  const calls = [];
  for (const args of [optionsBase, { ...optionsBase, aab: 'test.aab', expectedVersionCode: undefined }]) {
    expect(() => verifyAndroidRelease(args, commands({}, calls))).toThrow('Invalid verification mode');
  }
  expect(calls).toHaveLength(0);
});

test.skipIf(process.platform === 'win32')('signed outputs share one pinned certificate and strict temporary trust', () => {
  const key = generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey;
  const result = Bun.spawnSync(['openssl', 'req', '-new', '-x509', '-subj', '/CN=synthetic', '-key', '/dev/stdin'],
    { stdin: Buffer.from(key.export({ format: 'pem', type: 'pkcs8' })) });
  expect(result.exitCode).toBe(0);
  const pem = result.stdout.toString();
  const digest = createHash('sha256').update(Buffer.from(pem.split('\n').slice(1, -2).join(''), 'base64')).digest('hex');
  expect(extractSinglePemCertSha256(pem)).toBe(digest);
  expect(() => extractSinglePemCertSha256(pem + pem)).toThrow();
  const args = { ...optionsBase, aab: 'test.aab', expectedCertSha256: digest.toUpperCase() };
  const calls = [];
  expect(verifyAndroidRelease(args, commands({ pem, digest }, calls))).toBe(digest);
  expect(calls.filter(call => call.includes('-lW'))).toHaveLength(4);
  expect(() => verifyAndroidRelease(args, commands({ pem, digest, proto: proto({ dataExtractionRules: '' }) }))).toThrow('data extraction');
  expect(() => verifyAndroidRelease(args, commands({ pem, digest, network: network('true', ['user']) }))).toThrow('trust anchor');
  const strict = calls.find(call => call[0] === 'jarsigner');
  expect(strict).toContain('-strict');
  expect(existsSync(dirname(strict[strict.indexOf('-keystore') + 1]))).toBe(false);
  expect(calls.some(call => call.includes('-P') && call.includes('16'))).toBe(true);
  for (const patch of [{ digest: '0'.repeat(64) }, { proto: proto({ allowBackup: true }) }, { proto: proto({ debuggable: true }) }]) {
    expect(() => verifyAndroidRelease(args, commands({ pem, digest, ...patch }))).toThrow();
  }
});
