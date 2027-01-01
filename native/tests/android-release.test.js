import { expect, test } from 'bun:test';
import { createHash, generateKeyPairSync } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { apkSignerFingerprint, apksignerArgs, buildArguments, options, signingInputs, verifySignatures } from '../scripts/android-release';
import { parseAapt2Badging, applicationAttributes, resolveXmlResourcePath, scratch, verifyAndroidRelease, verifyNoNativeCode, verifyPayload, verifySingleManifest } from '../scripts/verify-android-release';

const bundle = 'com.garconcode.garcon';
const permissions = ['android.permission.INTERNET', 'android.permission.ACCESS_LOCAL_NETWORK',
  bundle + '.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION'];

test('operator requires one approved version code and builds both formats together', () => {
  const args = ['--sha', 'a'.repeat(40), '--output', 'out', '--version-code'];
  for (const code of ['0', '-1', '1.2', '01', '2100000001']) expect(() => options([...args, code])).toThrow();
  for (const code of ['1', '2100000000']) {
    const build = buildArguments(options([...args, code]).versionCode);
    expect(build).toEqual(['native/android/gradlew', '-p', 'native/android', '--no-daemon', '--max-workers=1', ':app:testDebugUnitTest',
      ':app:assembleRelease', ':app:bundleRelease', '-Pgarcon.versionCode=' + code]);
  }
});

test.skipIf(process.platform === 'win32')('operator refuses partial, empty, multiline and invalid signing inputs', () => scratch(dir => {
  const file = join(dir, 'input');
  const env = { ANDROID_KEYSTORE_FILE: file, ANDROID_KEY_ALIAS: 'example', ANDROID_STORE_PASSWORD_FILE: file,
    ANDROID_SIGNING_CERT_SHA256: 'a'.repeat(64) };
  for (const data of ['', '\r\n', 'one\ntwo', 'one\n\n', 'one\r\n\r\n', 'one\r\n\n']) {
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

test('apksigner uses one shared store password file', () => {
  const args = apksignerArgs({ keystore: 'store', alias: 'example', store: 'password', input: 'unsigned', out: 'signed' });
  expect(args).not.toContain('--key-pass');
  expect(args.filter(value => value === 'file:password')).toHaveLength(1);
  expect(args.slice(-3)).toEqual(['--out', 'signed', 'unsigned']);
});

const badging = "package: name='" + bundle + "' versionCode='501' versionName='1.2.3'\nminSdkVersion:'24'\ntargetSdkVersion:'37'" +
  permissions.map(name => "\nuses-permission: name='" + name + "'").join('');
const manifest = `N: android=http://schemas.android.com/apk/res/android
  E: manifest (line=1)
    E: application (line=8)
      A: android:allowBackup(0x01010280)=false
      A: android:fullBackupContent(0x010104eb)=false
      A: android:dataExtractionRules(0x0101060c)=@0x7f120002
      A: android:networkSecurityConfig(0x01010527)=@0x7f120003`;
const bundleManifest = manifest.replace('@0x7f120002', '@xml/extraction').replace('@0x7f120003', '@xml/config');
const resources = `resource 0x7f120002 xml/extraction
    () (file) res/e.xml type=XML
resource 0x7f120003 xml/config
    () (file) res/q.xml type=XML`;
const network = `N: android=http://schemas.android.com/apk/res/android
  E: network-security-config (line=1)
    E: base-config (line=2)
      A: cleartextTrafficPermitted=true
      E: trust-anchors (line=3)
        E: certificates (line=4)
          A: src="system" (Raw: "system")`;
const extractionDomains = ['root', 'file', 'database', 'sharedpref', 'external',
  'device_root', 'device_file', 'device_database', 'device_sharedpref'];
const extractionDump = (pathFirst = false) => '  E: data-extraction-rules (line=1)\n' + ['cloud-backup', 'device-transfer'].flatMap(section => [
  `    E: ${section} (line=2)`,
  ...extractionDomains.flatMap(domain => {
    const attributes = [
      `        A: domain="${domain}" (Raw: "${domain}")`,
      '        A: path="." (Raw: ".")',
    ];
    return ['      E: exclude (line=3)', ...(pathFirst ? attributes.reverse() : attributes)];
  }),
]).join('\n');
const extraction = extractionDump();
const bundleExtraction = extractionDump(true);
const expectedMetadata = { package: bundle, versionName: '1.2.3', versionCode: '501', minSdkVersion: '24', targetSdkVersion: '37', debuggable: false };

test('real aapt2 dumps resolve R8 resource paths and release metadata', () => {
  const application = applicationAttributes(manifest);
  const bundleApplication = applicationAttributes(bundleManifest);
  expect(parseAapt2Badging(badging)).toEqual(expectedMetadata);
  expect(resolveXmlResourcePath(application, resources, 'networkSecurityConfig')).toBe('res/q.xml');
  expect(resolveXmlResourcePath(application, resources, 'dataExtractionRules')).toBe('res/e.xml');
  expect(resolveXmlResourcePath(bundleApplication, resources, 'networkSecurityConfig')).toBe('res/q.xml');
  expect(resolveXmlResourcePath(bundleApplication, resources, 'dataExtractionRules')).toBe('res/e.xml');
  expect(() => resolveXmlResourcePath(application, resources.replace('0x7f120003', '0x7f120004'), 'networkSecurityConfig')).toThrow();
  const missing = applicationAttributes(manifest.replace('A: android:dataExtractionRules(0x0101060c)=@0x7f120002', ''));
  expect(() => resolveXmlResourcePath(missing, resources, 'dataExtractionRules')).toThrow('Missing dataExtractionRules');
});

test('only the AndroidX graphics path library is allowed for each supported ABI and format', () => {
  for (const abi of ['arm64-v8a', 'armeabi-v7a', 'x86', 'x86_64']) {
    verifyNoNativeCode(['classes.dex', `lib/${abi}/libandroidx.graphics.path.so`]);
    verifyNoNativeCode(['base/dex/classes.dex', `base/lib/${abi}/libandroidx.graphics.path.so`], 'aab');
  }
  for (const name of ['lib/x86_64/other.so', 'lib/riscv64/libandroidx.graphics.path.so',
    'lib/x86_64/nested/libandroidx.graphics.path.so', 'base/lib/x86_64/libandroidx.graphics.path.so']) {
    expect(() => verifyNoNativeCode(['classes.dex', name])).toThrow('native code');
  }
  for (const name of ['base/lib/x86_64/other.so', 'lib/x86_64/libandroidx.graphics.path.so',
    'base/lib/riscv64/libandroidx.graphics.path.so', 'base/other/lib/x86_64/libandroidx.graphics.path.so']) {
    expect(() => verifyNoNativeCode(['base/classes.dex', name], 'aab')).toThrow('native code');
  }
  expect(() => verifyNoNativeCode([''])).toThrow('empty archive');
});

test('archives allow exactly one manifest at the format-specific path', () => {
  verifySingleManifest(['AndroidManifest.xml', 'classes.dex']);
  verifySingleManifest(['base/manifest/AndroidManifest.xml', 'base/dex/classes.dex'], 'aab');
  for (const format of ['apk', 'aab']) {
    const expected = format === 'apk' ? 'AndroidManifest.xml' : 'base/manifest/AndroidManifest.xml';
    expect(() => verifySingleManifest(['classes.dex'], format)).toThrow('AndroidManifest.xml');
    expect(() => verifySingleManifest([expected, 'feature/manifest/AndroidManifest.xml'], format)).toThrow('AndroidManifest.xml');
    expect(() => verifySingleManifest(['other/AndroidManifest.xml'], format)).toThrow('AndroidManifest.xml');
  }
});

const optionsBase = { apk: 'test.apk', aab: 'test.aab', expectedVersion: '1.2.3', expectedVersionCode: 501 };

function commands(overrides = {}, calls = []) {
  return args => {
    calls.push(args);
    const tool = basename(args[0]);
    if (tool === 'aapt2') {
      const format = args[3] === 'test.apk' ? 'apk' : 'aab';
      const patch = overrides[format] ?? {};
      if (args[2] === 'badging') return Buffer.from(patch.badging ?? badging);
      if (args[2] === 'resources') return Buffer.from(patch.resources ?? resources);
      const file = args.at(-1);
      if (file === 'AndroidManifest.xml') return Buffer.from(patch.manifest ?? (format === 'apk' ? manifest : bundleManifest));
      if (file === 'res/q.xml') return Buffer.from(patch.network ?? network);
      if (file === 'res/e.xml') return Buffer.from(patch.extraction ?? (format === 'apk' ? extraction : bundleExtraction));
      return Buffer.alloc(0);
    }
    if (tool === 'unzip' && args[1] === '-Z1') {
      const format = args[2].endsWith('.aab') ? 'aab' : 'apk';
      const patch = overrides[format] ?? {};
      return Buffer.from(patch.entries ?? (format === 'aab'
        ? 'base/manifest/AndroidManifest.xml\nbase/dex/classes.dex\nbase/assets/bridge.js\nbase/lib/x86_64/libandroidx.graphics.path.so'
        : 'AndroidManifest.xml\nclasses.dex\nassets/bridge.js\nlib/arm64-v8a/libandroidx.graphics.path.so'));
    }
    return Buffer.alloc(0);
  };
}

test('unsigned gate checks both formats with one reader and no signing tools', () => {
  const calls = [];
  verifyAndroidRelease(optionsBase, commands({}, calls));
  expect(calls.filter(call => call[1] === 'dump' && call[2] === 'badging')).toHaveLength(2);
  expect(calls.filter(call => call.includes('-Z1'))).toHaveLength(2);
  const jar = calls.find(call => call[0] === 'jar');
  expect(jar.slice(0, 4)).toEqual(['jar', '--create', '--no-manifest', '--file']);
  expect(jar.filter(value => value === '-C')).toHaveLength(3);
  expect(jar).toContain('AndroidManifest.xml');
  expect(jar).toContain('resources.pb');
  expect(jar.at(-1)).toBe('res');
  expect(calls.some(call => ['keytool', 'jarsigner', 'apksigner'].includes(basename(call[0])))).toBe(false);
});

function expectFormatRejection(patch, reason) {
  for (const format of ['apk', 'aab']) {
    expect(() => verifyAndroidRelease(optionsBase, commands({ [format]: typeof patch === 'function' ? patch(format) : patch })), format).toThrow(reason);
  }
}

test('unsigned gate rejects wrong metadata, permissions, backup and native code independently in both formats', () => {
  for (const extra of ["\nuses-permission: name='android.permission.CAMERA'", "\nuses-permission-sdk-23: name='unknown'"]) {
    expectFormatRejection({ badging: badging + extra }, 'permissions');
  }
  expectFormatRejection({ badging: badging.replace(permissions[1], permissions[0]) }, 'permissions');
  for (const [value, reason] of [
    [badging + '\napplication-debuggable', 'metadata'],
    [badging.replace(bundle, 'other'), 'metadata'],
    [badging.replace("minSdkVersion:'24'", "minSdkVersion:'29'"), 'metadata'],
    [badging.replace('37', '36'), 'metadata'],
    [badging.replace('501', '502'), 'versionCode'],
    [badging.replace('1.2.3', '1.2.4'), 'metadata'],
  ]) expectFormatRejection({ badging: value }, reason);
  expectFormatRejection({ entries: '' }, 'empty archive');
  expectFormatRejection({ entries: 'lib/arm64-v8a/other.so' }, 'native code');
  expectFormatRejection(format => ({ entries: (format === 'aab'
    ? 'base/manifest/AndroidManifest.xml\nbase/dex/classes.dex\nbase/assets/bridge.js'
    : 'AndroidManifest.xml\nclasses.dex\nassets/bridge.js') + '\nfeature/manifest/AndroidManifest.xml' }), 'AndroidManifest.xml');
  expectFormatRejection({ manifest: manifest.replace('allowBackup(0x01010280)=false', 'allowBackup(0x01010280)=true') }, 'backup');
  expectFormatRejection({ manifest: manifest.replace('fullBackupContent(0x010104eb)=false', 'fullBackupContent(0x010104eb)=true') }, 'backup');
  expectFormatRejection({ manifest: manifest.replace('E: application', 'E: activity') }, 'backup');
});

const payloads = { apk: ['classes.dex', 'assets/bridge.js'], aab: ['base/dex/classes.dex', 'base/assets/bridge.js'] };
const listing = (format, payload) => [format === 'aab' ? 'base/manifest/AndroidManifest.xml' : 'AndroidManifest.xml',
  ...payload, (format === 'aab' ? 'base/' : '') + 'lib/x86_64/libandroidx.graphics.path.so'].join('\n');

test('each format must carry its code and the bridge script at its own path', () => {
  for (const format of ['apk', 'aab']) {
    const entries = listing(format, payloads[format]).split('\n');
    verifyPayload(entries, format);
    verifyPayload([...entries, (format === 'aab' ? 'base/dex/' : '') + 'classes2.dex'], format);
  }
  for (const remaining of [payload => payload.slice(1), payload => payload.slice(0, 1)]) {
    expectFormatRejection(format => ({ entries: listing(format, remaining(payloads[format])) }), 'code or bridge script');
  }
  const other = { apk: 'aab', aab: 'apk' };
  for (const mutate of [format => payloads[other[format]],
    format => payloads[format].map(name => name.replace('bridge.js', 'nested/bridge.js')),
    format => payloads[format].map(name => name.replace('classes.dex', 'classes2.dex'))]) {
    expectFormatRejection(format => ({ entries: listing(format, mutate(format)) }), 'code or bridge script');
  }
});

test('application attributes require the Android namespace and accept its full URI', () => {
  for (const name of ['allowBackup', 'fullBackupContent', 'dataExtractionRules', 'networkSecurityConfig']) {
    expectFormatRejection({ manifest: manifest.replace(`A: android:${name}`, `A: ${name}`) }, 'Android namespace');
  }
  const fullUri = manifest.replaceAll('A: android:', 'A: http://schemas.android.com/apk/res/android:');
  verifyAndroidRelease(optionsBase, commands({ apk: { manifest: fullUri }, aab: { manifest: fullUri } }));
});

test('network and extraction policies require exact element paths and attributes independently in both formats', () => {
  const misplaced = network.replace('      A: cleartextTrafficPermitted=true\n', '')
    + '\n    E: domain-config (line=6)\n      A: cleartextTrafficPermitted=true';
  const siblingAnchors = network.replace('      E: trust-anchors', '    E: trust-anchors')
    .replace('        E: certificates', '      E: certificates');
  const rootExclusion = extraction.replace('      E: exclude', '  E: exclude');
  for (const [patch, reason] of [
    [{ network: misplaced }, 'network security policy'],
    [{ network: siblingAnchors }, 'network security policy'],
    [{ network: network.replace('system', 'user') }, 'network security policy'],
    [{ network: network + '\n      A: debugOverridden=true' }, 'network security policy'],
    [{ manifest: manifest.replace('A: android:dataExtractionRules(0x0101060c)=@0x7f120002', '') }, 'dataExtractionRules'],
    [{ manifest: manifest.replace('0x7f120003', '0x7f120004') }, 'networkSecurityConfig'],
    [{ extraction: '' }, 'data extraction rules'],
    [{ extraction: rootExclusion }, 'data extraction rules'],
    [{ extraction: extraction.slice(0, extraction.indexOf('    E: device-transfer')) }, 'data extraction rules'],
    [{ extraction: extraction.replace('        A: path="." (Raw: ".")', '') }, 'data extraction rules'],
  ]) expectFormatRejection(patch, reason);
});

test('release verification requires both formats and a version code before tool execution', () => {
  for (const args of [{ ...optionsBase, aab: undefined }, { ...optionsBase, expectedVersionCode: undefined }]) {
    const calls = [];
    expect(() => verifyAndroidRelease(args, commands({}, calls))).toThrow('Invalid verification mode');
    expect(calls).toHaveLength(0);
  }
});

test('APK signer parsing accepts one pinned Build Tools 37 certificate', () => {
  for (const scheme of ['V1', 'V2', 'V3.0']) {
    for (const newline of ['\n', '\r\n']) {
      const output = [
        'Verifies', 'Number of signers: 1',
        `${scheme} Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`,
        `${scheme} Signer: public key SHA-256 digest: ${'CD'.repeat(32)}`,
        `Source Stamp Signer: certificate SHA-256 digest: ${'EF'.repeat(32)}`, '',
      ].join(newline);
      expect(apkSignerFingerprint(output)).toBe('ab'.repeat(32));
    }
  }
});

test('APK signer parsing rejects incomplete, rotated, or ambiguous identities', () => {
  const certificate = `V3.0 Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`;
  const output = `Number of signers: 1\n${certificate}\n`;
  for (const invalid of [
    '', certificate, `${output}${certificate}\n`, output.replace('signers: 1', 'signers: 2'),
    `${output}Number of signers: 1\n`, output.replace('AB'.repeat(32), 'truncated'),
    output.replace('V3.0 Signer:', 'Signer #1'), output.replace('V3.0 Signer:', 'V2 Signer #1:'),
    output.replace('V3.0 Signer:', 'Source Stamp Signer:'), output.replace('certificate SHA-256', 'public key SHA-256'),
    `${output}V2 Signer #2: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.1 Signer: (minSdkVersion=33, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.2 Hybrid PQC Signer: (minSdkVersion=37, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}Unknown Signer: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
  ]) expect(() => apkSignerFingerprint(invalid)).toThrow('exactly one');
});

test.skipIf(process.platform === 'win32')('signed outputs share one pinned certificate and strict signing-keystore trust', () => {
  const key = generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey;
  const result = Bun.spawnSync(['openssl', 'req', '-new', '-x509', '-subj', '/CN=synthetic', '-key', '/dev/stdin'],
    { stdin: Buffer.from(key.export({ format: 'pem', type: 'pkcs8' })) });
  expect(result.exitCode).toBe(0);
  const pem = result.stdout.toString();
  const digest = createHash('sha256').update(Buffer.from(pem.split('\n').slice(1, -2).join(''), 'base64')).digest('hex');
  const args = { apk: 'test.apk', aab: 'test.aab', keystore: 'private.p12', alias: 'example', store: 'password', expectedCertSha256: digest.toUpperCase() };
  const signCommands = (patch = {}, calls = []) => command => {
    calls.push(command);
    if (command[1] === 'verify') return Buffer.from('Number of signers: 1\nV3.0 Signer: certificate SHA-256 digest: ' + (patch.digest ?? digest));
    if (command[1] === '-printcert') return Buffer.from(patch.pem ?? pem);
    return Buffer.alloc(0);
  };
  const calls = [];
  expect(verifySignatures(args, signCommands({}, calls))).toBe(digest);
  expect(calls[0].slice(1)).toEqual(['-c', '-P', '16', '4', 'test.apk']);
  expect(calls.find(call => call[0] === 'jarsigner')).toEqual([
    'jarsigner', '-verify', '-strict', '-keystore', 'private.p12', '-storepass:file', 'password', 'test.aab', 'example',
  ]);
  expect(() => verifySignatures(args, signCommands({ pem: pem + pem }))).toThrow('one bundle certificate');
  expect(() => verifySignatures(args, signCommands({ digest: '0'.repeat(64) }))).toThrow('Wrong Android signer');
  const otherKey = generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey;
  const other = Bun.spawnSync(['openssl', 'req', '-new', '-x509', '-subj', '/CN=other', '-key', '/dev/stdin'],
    { stdin: Buffer.from(otherKey.export({ format: 'pem', type: 'pkcs8' })) });
  expect(other.exitCode).toBe(0);
  expect(() => verifySignatures(args, signCommands({ pem: other.stdout.toString() }))).toThrow('Wrong Android signer');
});
