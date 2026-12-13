import { expect, test } from 'bun:test';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { mkdirSync, readFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { checkOptions, checkSigning, checkSymbols } from '../scripts/verify-ios-release.ts';
import { root, sole } from '../scripts/ios-device.ts';

const read = path => readFileSync(resolve(root, path), 'utf8');
const workflow = Bun.YAML.parse(read('codemagic.yaml')).workflows['ios-testflight'];

test('only manual protected uploads with explicit absolute artifacts', () => {
  expect(workflow.triggering).toBeUndefined();
  expect(workflow.instance_type).toBe('mac_mini_m2');
  expect(workflow.max_build_duration).toBe(60);
  expect(workflow.environment).toEqual({ xcode: '27.2', groups: ['garcon_ios_signing'], vars: {
    BUNDLE_ID: 'com.garconcloud.garcon', CARGO_BUILD_JOBS: '1',
  } });
  expect(workflow.artifacts).toEqual(['*.ipa', '*.dSYM.zip', 'receipt.json'].map(name => '$CM_BUILD_DIR/native/artifacts/ios-release/' + name));
  expect(workflow.publishing.app_store_connect.submit_to_testflight).toBe(false);
  expect(workflow.publishing.app_store_connect.submit_to_app_store).toBe(false);
  expect(workflow.scripts.map(step => step.script)).toEqual([
    'bash native/scripts/ios-preflight.sh', 'bash native/scripts/ios-prepare.sh',
    'bash native/scripts/ios-archive.sh', 'bun native/scripts/verify-ios-release.ts',
  ]);
  const prepare = read('native/scripts/ios-prepare.sh');
  for (const token of ['xcodebuild -version', '--sdk iphoneos', 'aarch64-apple-ios', 'install --frozen-lockfile', 'release:check', 'test:host', 'ios init --ci --skip-targets-install']) expect(prepare).toContain(token);
  const archive = read('native/scripts/ios-archive.sh');
  expect(archive).not.toMatch(/--no-sign|--build-number|exec >\/dev\/null/);
  expect(archive.match(/>\/dev\/null 2>&1/g)).toHaveLength(4);
  expect(read('native/scripts/ios-prepare.sh')).toContain('if [[ -n "${CM_ENV:-}" ]]');
  for (const token of ['--strict-match-identifier', 'IOS_APP_STORE', 'manageAppVersionAndBuildNumber":false', '--archive-only --config', 'bundleVersion', 'xcodebuild -exportArchive', 'shopt -s nullglob']) expect(archive).toContain(token);
});

test('Bash guards explicitly abort on failed assertions', () => {
  for (const script of ['ios-preflight.sh', 'ios-prepare.sh']) {
    const checks = read('native/scripts/' + script).split('\n').filter(line => line.includes('[['));
    expect(checks.length).toBeGreaterThan(0);
    for (const line of checks) expect(line.trim()).toMatch(/^if \[\[|\]\] \|\| exit 1$/);
  }
});

test.skipIf(process.platform === 'win32')('release preflight fails closed without exposing inputs', () => {
  const sha = Bun.spawnSync(['git', 'rev-parse', 'HEAD'], { cwd: root }).stdout.toString().trim();
  const keys = ['APPLE_DEVELOPMENT_TEAM', 'APP_STORE_CONNECT_PRIVATE_KEY', 'CERTIFICATE_PRIVATE_KEY', 'APP_STORE_CONNECT_KEY_IDENTIFIER', 'APP_STORE_CONNECT_ISSUER_ID'];
  const env = { PATH: process.env.PATH, CM_BRANCH: 'main', CM_COMMIT: sha, APPROVED_SHA: sha,
    BUNDLE_ID: 'com.garconcloud.garcon', PROJECT_BUILD_NUMBER: '7', ...Object.fromEntries(keys.map(k => [k, 'synthetic'])) };
  const run = patch => {
    const inputs = { ...env, ...patch };
    for (const key of Object.keys(inputs)) if (inputs[key] === undefined) delete inputs[key];
    const result = Bun.spawnSync(['bash', 'native/scripts/ios-preflight.sh'], { cwd: root, env: inputs });
    expect(result.stdout.toString() + result.stderr.toString()).not.toContain('synthetic');
    return result.exitCode;
  };
  expect(run({})).toBe(0);
  for (const key of Object.keys(env).filter(key => key !== 'PATH')) {
    expect(run({ [key]: undefined })).toBe(1);
    expect(run({ [key]: '' })).toBe(1);
  }
  for (const patch of [{ CM_BRANCH: 'topic' }, { APPROVED_SHA: '0'.repeat(40) }, { CM_COMMIT: 'bad' }, { BUNDLE_ID: 'other' },
    ...['0', '-1', 'nan', '1.5'].map(PROJECT_BUILD_NUMBER => ({ PROJECT_BUILD_NUMBER }))]) expect(run(patch)).toBe(1);
}, 30000);

test('export and signed identity require an unexpired distribution profile', () => {
  const team = 'TEST';
  const options = { method: 'app-store', teamID: team, manageAppVersionAndBuildNumber: false, provisioningProfiles: { 'com.garconcloud.garcon': 'fixture' } };
  checkOptions(options, team);
  for (const patch of [{ destination: 'upload' }, { method: 'enterprise' }, { teamID: 'wrong' }, { testFlightInternalTestingOnly: true }, { manageAppVersionAndBuildNumber: true }]) {
    expect(() => checkOptions({ ...options, ...patch }, team)).toThrow();
  }
  const signed = { 'application-identifier': 'TEST.com.garconcloud.garcon', 'com.apple.developer.team-identifier': team, 'beta-reports-active': true };
  const profile = { Entitlements: signed, TeamIdentifier: [team], ExpirationDate: '2099-01-01' };
  const identity = 'TeamIdentifier=TEST\nAuthority=Apple Distribution: Synthetic';
  checkSigning(team, signed, profile, identity);
  for (const patch of [{ 'beta-reports-active': false }, { 'beta-reports-active': undefined }, { 'get-task-allow': true }, { 'application-identifier': 'other' }, { 'com.apple.developer.team-identifier': 'other' }, { 'com.apple.developer.testflight-internal-only': true }]) {
    const bad = { ...signed, ...patch };
    expect(() => checkSigning(team, bad, profile, identity)).toThrow();
    expect(() => checkSigning(team, signed, { ...profile, Entitlements: bad }, identity)).toThrow();
  }
  for (const patch of [{ ProvisionedDevices: [] }, { ProvisionsAllDevices: true }, { ExpirationDate: '2000-01-01' }, { TeamIdentifier: ['other'] }]) {
    expect(() => checkSigning(team, signed, { ...profile, ...patch }, identity)).toThrow();
  }
  expect(() => checkSigning(team, signed, profile, 'unsigned')).toThrow();
  const uuid = 'UUID: 12345678-1234-1234-1234-123456789abc (arm64)';
  checkSymbols(uuid, uuid);
  checkSymbols(uuid, 'fixture\n' + uuid.toUpperCase());
  expect(() => checkSymbols(uuid, uuid.replace('abc', 'def'))).toThrow();
  const dir = mkdtempSync(resolve(tmpdir(), 'garcon-ipa-test-'));
  try {
    expect(() => sole(dir, '.ipa')).toThrow();
    for (const name of ['one.ipa', 'two.ipa']) writeFileSync(resolve(dir, name), '');
    expect(() => sole(dir, '.ipa')).toThrow();
  } finally {
    rmSync(dir, { recursive: true });
  }
});

test.skipIf(process.platform !== 'linux')('mock Mac gates reject old tools, stale products and failed signatures before staging', () => {
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-ios-gates-'));
  const sha = '1'.repeat(40);
  const env = {
    PATH: cwd + ':/usr/bin:/bin', HOME: cwd, CM_BUILD_DIR: cwd, CM_BRANCH: 'main', CM_COMMIT: sha,
    APPROVED_SHA: sha, BUNDLE_ID: 'com.garconcloud.garcon', PROJECT_BUILD_NUMBER: '9',
    APPLE_DEVELOPMENT_TEAM: 'TEST', APP_STORE_CONNECT_PRIVATE_KEY: 'synthetic',
    APP_STORE_CONNECT_KEY_IDENTIFIER: 'synthetic', APP_STORE_CONNECT_ISSUER_ID: 'synthetic',
    CERTIFICATE_PRIVATE_KEY: 'synthetic',
  };
  const command = (name, body) => writeFileSync(resolve(cwd, name), '#!/bin/bash\nset -eu\n' + body + '\n', { mode: 0o755 });
  const invoke = (file, patch = {}) => {
    const runner = file.endsWith('.ts') ? process.execPath : 'bash';
    const result = Bun.spawnSync([runner, 'native/scripts/' + file], { cwd, env: { ...env, ...patch } });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(output).not.toContain('sensitive-fixture');
    if (file === archive && result.exitCode === 0) expect(output).toContain('Xcode 27.2');
    if (patch.PROJECT_BUILD_NUMBER) expect(output).toContain('Invalid build');
    return result.exitCode;
  };
  const prepare = 'ios-prepare.sh', archive = 'ios-archive.sh', verify = 'verify-ios-release.ts';
  const apple = resolve(cwd, 'native/src-tauri/gen/apple');
  const mkdir = path => mkdirSync(path, { recursive: true });
  try {
    mkdir(resolve(cwd, 'native/scripts'));
    for (const path of ['package.json', 'rust-toolchain.toml', ...[prepare, archive, verify, 'ios-device.ts', 'ios-preflight.sh'].map(name => 'native/scripts/' + name)]) {
      writeFileSync(resolve(cwd, path), read(path));
    }
    command('rustc', 'echo "rustc ${RUST_VERSION:-1.99.1} (synthetic)"');
    command('rustup', 'exit 0');
    command('brew', '[[ "$HOMEBREW_NO_AUTO_UPDATE" == 1 ]]');
    for (const name of ['keychain', 'app-store-connect', 'xcode-project']) command(name, 'echo sensitive-fixture; echo sensitive-fixture >&2');
    command('git', 'echo "$CM_COMMIT"');
    command('xcodebuild', 'echo "Xcode ${XCODE:-27.2}"');
    command('xcrun', 'if [[ "$1" == vtool ]]; then echo "platform IOS"; else echo "${SDK:-27.2}"; fi');
    command('bun', `if [[ "$1" == --version ]]; then echo 1.4.3; fi
if [[ "$*" == *--archive-only* ]]; then mkdir -p native/src-tauri/gen/apple/build/test.xcarchive/Products/Applications/Garcon.app; fi`);
    expect(invoke(prepare, { XCODE: '26' })).not.toBe(0);
    expect(invoke(prepare, { SDK: '26.1' })).not.toBe(0);
    expect(invoke(prepare, { SDK: 'invalid' })).toBe(1);
    expect(invoke(prepare, { XCODE: 'unknown' })).toBe(1);
    expect(invoke(prepare, { RUST_VERSION: '1.99.0' })).not.toBe(0);
    expect(invoke(prepare)).toBe(0);
    expect(invoke(archive)).not.toBe(0);
    mkdir(resolve(apple, 'Test.xcodeproj'));
    expect(invoke(archive)).toBe(0);
    expect(invoke(prepare)).not.toBe(0);
    expect(invoke(archive)).not.toBe(0);
    expect(invoke(verify)).not.toBe(0);
    mkdir(resolve(cwd, 'native/artifacts/ios-export'));
    writeFileSync(resolve(cwd, 'native/artifacts/ios-export/fixture.ipa'), 'fixture');
    command('plutil', `echo '{"CFBundleIdentifier":"com.garconcloud.garcon","CFBundleExecutable":"Garcon","CFBundleVersion":"9","CFBundleShortVersionString":"${JSON.parse(read('package.json')).version}","UIDeviceFamily":[1,2],"MinimumOSVersion":"17.4","DTSDKName":"iphoneos27.2","CFBundleSupportedPlatforms":["iPhoneOS"]}'`);
    command('lipo', 'echo arm64');
    command('dwarfdump', 'echo "UUID: 12345678-1234-1234-1234-123456789abc (arm64)"');
    command('ditto', 'if [[ "$1" == -x ]]; then mkdir -p "$4/Payload/Garcon.app"; else echo symbols > "$5"; fi');
    const grants = { 'application-identifier': 'TEST.com.garconcloud.garcon', 'com.apple.developer.team-identifier': 'TEST', 'beta-reports-active': true };
    const dump = data => `python3 -c 'import json,plistlib,sys,datetime; p=json.loads(sys.argv[1]); p.update({"ExpirationDate":datetime.datetime(2099,1,1)} if "Entitlements" in p else {}); sys.stdout.buffer.write(plistlib.dumps(p))' '${JSON.stringify(data)}'`;
    command('security', dump({ Entitlements: grants, TeamIdentifier: ['TEST'] }));
    command('codesign', `case "$1" in
--verify) [[ "$*" == "--verify --deep --strict "* ]] && [[ "$*" != *"\${FAIL_PATH:-absent}"* ]] ;;
-dv) printf "Authority=Apple Distribution: Synthetic\\nTeamIdentifier=TEST\\n" >&2 ;;
-d) [[ "$2" == --entitlements && "$3" == - && "$4" == --xml ]] || exit 1
${dump(grants)} ;;
esac`);
    expect(invoke(verify, { FAIL_PATH: 'Products' })).not.toBe(0);
    expect(invoke(verify, { FAIL_PATH: 'Payload' })).not.toBe(0);
    expect(invoke(verify, { PROJECT_BUILD_NUMBER: '10' })).not.toBe(0);
    expect(invoke(verify)).toBe(0);
    const receipt = JSON.parse(readFileSync(resolve(cwd, 'native/artifacts/ios-release/receipt.json'), 'utf8'));
    expect(receipt.sha).toBe(sha);
    expect(receipt.hashes['Garcon.ipa']).toMatch(/^[a-f0-9]{64}$/);
  } finally {
    rmSync(cwd, { recursive: true });
  }
}, 30000);
