import { expect, test } from 'bun:test';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { existsSync, mkdirSync, readFileSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { PNG } from 'pngjs';
import { checkOptions, checkSigning, checkSymbols } from '../scripts/verify-ios-release.ts';
import { checkCheckout, root, sole, validateCompiledIcons, validateDevice, validatePrivacyManifest } from '../scripts/ios-device.ts';
import { checkIconCatalog, iconVariants, syncIconCatalog, validateIcon } from '../scripts/ios-app.js';

const read = path => readFileSync(resolve(root, path), 'utf8');
const workflow = Bun.YAML.parse(read('codemagic.yaml')).workflows['ios-testflight'];
const bundle = 'com.garconcode.garcon';

test('only manual protected uploads with explicit absolute artifacts', () => {
  expect(workflow.triggering).toBeUndefined();
  expect(workflow.instance_type).toBe('mac_mini_m2');
  expect(workflow.max_build_duration).toBe(60);
  expect(workflow.environment).toEqual({ xcode: '27.2', groups: ['garcon_ios_signing'], vars: { BUNDLE_ID: bundle } });
  expect(workflow.artifacts).toEqual(['*.ipa', '*.dSYM.zip', 'receipt.json', 'undefined-symbols.txt'].map(name => '$CM_BUILD_DIR/native/artifacts/ios-release/' + name));
  expect(workflow.publishing.app_store_connect.submit_to_testflight).toBe(false);
  expect(workflow.publishing.app_store_connect.submit_to_app_store).toBe(false);
  expect(workflow.scripts.slice(0, 3).map(step => step.script)).toEqual([
    'bash native/scripts/ios-preflight.sh', 'bash native/scripts/ios-prepare.sh', 'bash native/scripts/ios-archive.sh',
  ]);
  expect(workflow.scripts[3].script).toContain('unset APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY');
  expect(workflow.scripts[3].script.trim().endsWith('bun native/scripts/verify-ios-release.ts')).toBe(true);
});

test('release tools are pinned and privacy metadata is regenerated into the app target', () => {
  const prepare = read('native/scripts/ios-prepare.sh');
  for (const token of ['xcodebuild -version', '--sdk iphoneos', 'aarch64-apple-ios', 'install --frozen-lockfile',
    'release:check', 'test:host', 'ios init --ci --skip-targets-install', 'Sources/garcon-native/PrivacyInfo.xcprivacy',
    'xcodegen generate --spec', 'CM_ENV', 'GITHUB_PATH', 'GITHUB_ENV', 'add_path', 'rustc --print sysroot',
    'POD_MISSING', 'GEM_MISSING', 'init-only/idevicesyslog', 'bun-v1.4.3', 'rustup/archive/1.29.3', 'XcodeGen/releases/download/2.49.1']) {
    expect(prepare).toContain(token);
  }
  expect(prepare).toContain("!= 'Version: 2.49.1'");
  expect(prepare.match(/download https:\S+ [a-f0-9]{64} /g)?.length).toBe(3);
  expect(prepare).not.toMatch(/brew|libimobiledevice|CARGO_BUILD_JOBS/);
  const archive = read('native/scripts/ios-archive.sh');
  expect(archive).toContain('ALLOW_SIGNING_CREATE:-false');
  expect(archive).toContain('fetch_args+=(--create)');
  expect(archive).toContain('CHECK_LATEST_TESTFLIGHT:-false');
  expect(archive).toContain('get-latest-testflight-build-number');
  expect(archive).toContain('"$APP_STORE_CONNECT_APP_ID" --platform IOS');
  expect(archive).not.toContain('--not-expired');
  expect(archive).toContain('bun native/scripts/ios-device.ts');
  expect(archive).not.toContain('--create >/dev/null');
  expect(archive).not.toContain('create=()');
  expect(archive).not.toContain('projects=(');
  expect(archive).not.toContain('archives=(');
  expect(archive).not.toContain('${#');
  expect(prepare).not.toContain('added_paths');
  expect(prepare).not.toContain('${#');
  expect(read('native/scripts/verify-ios-release.ts')).toContain('buildId: process.env.CM_BUILD_ID');
});

test.skipIf(process.platform === 'win32')('prepare installs only missing pinned tools and exports through each CI contract', () => {
  const runCase = ({ bun = false, rust = false, xcodegen = false, idevicesyslog = false, codemagic = false, github = false, githubEnv = false }) => {
    const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-prepare-tools-'));
    try {
      const bin = resolve(cwd, 'bin');
      const fixtures = resolve(cwd, 'fixtures');
      mkdirSync(bin, { recursive: true });
      mkdirSync(fixtures, { recursive: true });
      mkdirSync(resolve(cwd, 'native/scripts'), { recursive: true });
      mkdirSync(resolve(cwd, 'native/src-tauri'), { recursive: true });
      writeFileSync(resolve(cwd, 'rust-toolchain.toml'), '[toolchain]\nchannel = "1.99.1"\n');
      writeFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), read('native/scripts/ios-prepare.sh'));
      writeFileSync(resolve(cwd, 'native/src-tauri/PrivacyInfo.xcprivacy'), read('native/src-tauri/PrivacyInfo.xcprivacy'));
      const script = (directory, name, body) => writeFileSync(resolve(directory, name), '#!/usr/bin/env bash\nset -euo pipefail\n' + body + '\n', { mode: 0o755 });
      script(fixtures, 'bun', `if [[ "$#" -gt 0 && "$1" == --version ]]; then printf '1.4.3\\n'; exit 0; fi
if [[ "$*" == *"tauri ios init"* ]]; then
  found=$(command -v idevicesyslog || true)
  printf 'init-idevicesyslog=%s\\n' "$found" >> "$CALL_LOG"
  if [[ -n "$found" ]]; then
    set +e
    "$found"
    printf 'init-idevicesyslog-rc=%s\\n' "$?" >> "$CALL_LOG"
    set -e
  fi
  mkdir -p native/src-tauri/gen/apple/Sources/garcon-native
  : > native/src-tauri/gen/apple/project.yml
fi`);
      script(fixtures, 'rustc', `if [[ "$#" -gt 0 && "$1" == --print ]]; then printf '%s\\n' "$FIXTURES/sysroot"; else printf 'rustc 1.99.1 (synthetic)\\n'; fi`);
      script(fixtures, 'rustup', "printf 'target=%s CARGO_HOME=%s RUSTUP_HOME=%s\\n' \"$*\" \"$CARGO_HOME\" \"$RUSTUP_HOME\" >> \"$CALL_LOG\"");
      script(fixtures, 'rustup-init', "printf 'rustup-init\\n' >> \"$CALL_LOG\"");
      script(fixtures, 'xcodegen', `if [[ "$#" -gt 0 && "$1" == --version ]]; then printf 'Version: 2.49.1\\n'; fi`);
      for (const [installed, name] of [[bun, 'bun'], [rust, 'rustc'], [rust, 'rustup'], [xcodegen, 'xcodegen']]) {
        if (installed) writeFileSync(resolve(bin, name), readFileSync(resolve(fixtures, name), 'utf8'), { mode: 0o755 });
      }
      script(bin, 'xcodebuild', "printf 'Xcode 27.2\\n'");
      script(bin, 'xcrun', "printf '27.2\\n'");
      script(bin, 'plutil', 'exit 0');
      script(bin, 'pod', 'exit 0');
      if (idevicesyslog) script(bin, 'idevicesyslog', 'exit 0');
      script(bin, 'gem', 'exit 0');
      script(bin, 'shasum', 'exit 0');
      script(bin, 'curl', `output=''
while [[ "$#" -gt 0 ]]; do
  if [[ "$1" == -o ]]; then output=$2; shift 2; else shift; fi
done
printf 'download=%s\\n' "$output" >> "$CALL_LOG"
if [[ "$output" == */rustup-init ]]; then
  mkdir -p "$CARGO_HOME/bin"
  cp "$FIXTURES/rustc" "$CARGO_HOME/bin/rustc"
  cp "$FIXTURES/rustup" "$CARGO_HOME/bin/rustup"
  cp "$FIXTURES/rustup-init" "$output"
else
  printf 'synthetic-archive\\n' > "$output"
fi`);
      script(bin, 'ditto', `destination=\${@: -1}
printf 'extract=%s\\n' "$destination" >> "$CALL_LOG"
if [[ "$destination" == */bun ]]; then
  mkdir -p "$destination/bun-darwin-aarch64"
  cp "$FIXTURES/bun" "$destination/bun-darwin-aarch64/bun"
else
  mkdir -p "$destination/xcodegen/bin"
  cp "$FIXTURES/xcodegen" "$destination/xcodegen/bin/xcodegen"
fi`);
      const log = resolve(cwd, 'calls.log');
      const cmEnv = resolve(cwd, 'cm.env');
      const githubPath = resolve(cwd, 'github.path');
      const githubEnvFile = resolve(cwd, 'github.env');
      for (const path of [log, cmEnv, githubPath, githubEnvFile]) writeFileSync(path, '');
      const env = { PATH: bin + ':/usr/bin:/bin', HOME: cwd, TMPDIR: cwd, CALL_LOG: log, FIXTURES: fixtures };
      if (rust) Object.assign(env, { CARGO_HOME: resolve(cwd, 'preinstalled-cargo'), RUSTUP_HOME: resolve(cwd, 'preinstalled-rustup') });
      if (codemagic) env.CM_ENV = cmEnv;
      if (github) env.GITHUB_PATH = githubPath;
      if (githubEnv) env.GITHUB_ENV = githubEnvFile;
      const result = Bun.spawnSync(['bash', 'native/scripts/ios-prepare.sh'], { cwd, env });
      expect(result.stderr.toString(), result.stdout.toString() + result.stderr.toString()).toBe('');
      expect(result.exitCode).toBe(0);
      return {
        calls: readFileSync(log, 'utf8'),
        cmEnv: readFileSync(cmEnv, 'utf8'),
        githubPath: readFileSync(githubPath, 'utf8'),
        githubEnv: readFileSync(githubEnvFile, 'utf8'),
      };
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  };
  const fresh = runCase({ codemagic: true });
  expect(fresh.calls.match(/download=/g)).toHaveLength(3);
  expect(fresh.calls).toContain('rustup-init');
  expect(fresh.cmEnv).toContain('/bun/bun-darwin-aarch64');
  expect(fresh.cmEnv).toContain('/xcodegen/xcodegen/bin');
  expect(fresh.cmEnv).toContain('/cargo/bin');
  expect(fresh.cmEnv).toContain('/sysroot/bin');
  expect(fresh.cmEnv).toContain('RUSTUP_HOME=');
  expect(fresh.cmEnv).toContain('CARGO_HOME=');
  expect(fresh.cmEnv).not.toContain('init-only');
  expect(fresh.calls).toContain('/init-only/idevicesyslog');
  expect(fresh.calls).toContain('init-idevicesyslog-rc=1');
  expect(fresh.githubPath).toBe('');
  const freshGithub = runCase({ github: true, githubEnv: true });
  expect(freshGithub.calls.match(/download=/g)).toHaveLength(3);
  expect(freshGithub.githubEnv).toContain('RUSTUP_HOME=');
  expect(freshGithub.githubEnv).toContain('CARGO_HOME=');
  expect(freshGithub.githubPath).toContain('/sysroot/bin');
  expect(freshGithub.githubPath).not.toContain('init-only');
  const installed = runCase({ bun: true, rust: true, xcodegen: true, idevicesyslog: true, codemagic: true });
  expect(installed.calls).not.toContain('download=');
  expect(installed.calls).not.toContain('init-only');
  expect(installed.calls).toContain('init-idevicesyslog-rc=0');
  expect(installed.calls).toContain('CARGO_HOME=');
  expect(installed.calls).toContain('preinstalled-cargo');
  expect(installed.calls).toContain('preinstalled-rustup');
  expect(installed.cmEnv).toContain('PATH=');
  expect(installed.cmEnv).not.toContain('RUSTUP_HOME=');
  expect(installed.cmEnv).not.toContain('CARGO_HOME=');
  const github = runCase({ bun: true, rust: true, github: true, githubEnv: true });
  expect(github.calls.match(/download=/g)).toHaveLength(1);
  expect(github.calls).toContain('xcodegen.zip');
  expect(github.calls).toContain('preinstalled-cargo');
  expect(github.cmEnv).toBe('');
  expect(github.githubEnv).toBe('');
  expect(github.githubPath).toMatch(/^\/.*\/xcodegen\/xcodegen\/bin\n$/);
  expect(github.githubPath).not.toContain('PATH=');
}, 30000);

test.skipIf(process.platform === 'win32')('archive stubs cover signing modes secret scrubbing and post-archive checks', () => {
  const runCase = (patch = {}) => {
    const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-archive-'));
    try {
      const bin = resolve(cwd, 'bin');
      mkdirSync(bin, { recursive: true });
      if (!patch.noProject) mkdirSync(resolve(cwd, 'native/src-tauri/gen/apple/Test.xcodeproj'), { recursive: true });
      const log = resolve(cwd, 'calls.log');
      writeFileSync(log, '');
      const script = (name, body) => writeFileSync(resolve(bin, name), '#!/usr/bin/env bash\nset -euo pipefail\n' + body + '\n', { mode: 0o755 });
      script('app-store-connect', `printf 'asc=%s\\n' "$*" >> "$CALL_LOG"
if [[ "$1" == get-latest-testflight-build-number ]]; then printf '%s\\n' "$LATEST_BUILD"; exit 0; fi
if [[ "\${FAIL_PRIVATE:-false}" == true ]]; then
  printf '%s\\n' "$APP_STORE_CONNECT_PRIVATE_KEY" "$APP_STORE_CONNECT_KEY_IDENTIFIER" "$APP_STORE_CONNECT_ISSUER_ID" "$CERTIFICATE_PRIVATE_KEY"
  exit 1
fi`);
      script('keychain', "printf 'keychain=%s\\n' \"$*\" >> \"$CALL_LOG\"");
      script('xcode-project', "printf 'profiles=%s\\n' \"$*\" >> \"$CALL_LOG\"");
      script('bun', `secrets=empty
for key in APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY; do
  if printenv "$key" >/dev/null; then secrets="$secrets$key,"; fi
done
printf 'bun=%s secrets=%s team=%s\\n' "$*" "$secrets" "$APPLE_DEVELOPMENT_TEAM" >> "$CALL_LOG"
if [[ "$*" == *"tauri ios build"* ]]; then mkdir -p native/src-tauri/gen/apple/build/Test.xcarchive; fi`);
      script('xcodebuild', `secrets=empty
for key in APP_STORE_CONNECT_PRIVATE_KEY APP_STORE_CONNECT_KEY_IDENTIFIER APP_STORE_CONNECT_ISSUER_ID CERTIFICATE_PRIVATE_KEY; do
  if printenv "$key" >/dev/null; then secrets="$secrets$key,"; fi
done
printf 'export secrets=%s team=%s\\n' "$secrets" "$APPLE_DEVELOPMENT_TEAM" >> "$CALL_LOG"`);
      const env = {
        PATH: bin + ':/usr/bin:/bin', HOME: cwd, CALL_LOG: log, CM_BUILD_DIR: cwd,
        BUNDLE_ID: bundle, APPROVED_BUILD_NUMBER: '9', APP_STORE_CONNECT_APP_ID: '123456789',
        APPLE_DEVELOPMENT_TEAM: 'TEST', APP_STORE_CONNECT_PRIVATE_KEY: 'synthetic-secret-value',
        APP_STORE_CONNECT_KEY_IDENTIFIER: 'synthetic-secret-value', APP_STORE_CONNECT_ISSUER_ID: 'synthetic-secret-value',
        CERTIFICATE_PRIVATE_KEY: 'synthetic-secret-value', LATEST_BUILD: '8', ...patch,
      };
      delete env.noProject;
      for (const key of ['ALLOW_SIGNING_CREATE', 'CHECK_LATEST_TESTFLIGHT', 'FAIL_PRIVATE']) {
        if (env[key] === undefined) delete env[key];
      }
      const result = Bun.spawnSync(['bash', resolve(root, 'native/scripts/ios-archive.sh')], { cwd, env });
      return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), log: readFileSync(log, 'utf8') };
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  };
  for (const allow of [undefined, false, true]) {
    const result = runCase({ ALLOW_SIGNING_CREATE: allow, CHECK_LATEST_TESTFLIGHT: allow === false ? 'true' : undefined });
    expect(result.code, result.output).toBe(0);
    const fetch = result.log.split('\n').find(line => line.startsWith('asc=fetch-signing-files'));
    expect(fetch.includes('--create')).toBe(allow === true);
    expect(result.log).toContain('bun=native/scripts/ios-app.js secrets=empty team=TEST');
    expect(result.log).toMatch(/verify-ios-release\.ts --options.*secrets=empty team=TEST/);
    expect(result.log).toMatch(/tauri ios build.*secrets=empty team=TEST/);
    expect(result.log).toContain('bun=native/scripts/ios-device.ts secrets=empty team=TEST');
    expect(result.log).toContain('export secrets=empty team=TEST');
    expect(result.log.indexOf('bun=native/scripts/ios-app.js')).toBeLessThan(result.log.indexOf('bun=native/scripts/ios-device.ts'));
    expect(result.log).not.toContain('--not-expired');
  }
  const latest = runCase({ CHECK_LATEST_TESTFLIGHT: 'true', LATEST_BUILD: '9' });
  expect(latest.code).toBe(1);
  expect(latest.output).toContain('TESTFLIGHT_BUILD_NUMBER');
  expect(latest.log).toContain('get-latest-testflight-build-number');
  expect(latest.log).not.toContain('--not-expired');
  const failed = runCase({ FAIL_PRIVATE: 'true' });
  expect(failed.code).toBe(1);
  expect(failed.output).toContain('Failed: SIGNING_FILES');
  expect(failed.output).not.toContain('synthetic-secret-value');
  const missing = runCase({ noProject: true });
  expect(missing.code).toBe(1);
  expect(missing.output).toContain('XCODE_PROJECT');
}, 30000);

test.skipIf(process.platform === 'win32')('release preflight names invalid inputs without exposing values', () => {
  const sha = '1'.repeat(40);
  const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-preflight-'));
  const bin = resolve(cwd, 'bin');
  mkdirSync(bin, { recursive: true });
  writeFileSync(resolve(bin, 'git'), `#!/usr/bin/env bash
set -euo pipefail
if [[ "$1" == rev-parse ]]; then printf '%s\\n' "$MOCK_HEAD_SHA"; exit 0; fi
if [[ "$1" == status ]]; then printf '%s' "\${MOCK_GIT_STATUS:-}"; exit 0; fi
exit 1
`, { mode: 0o755 });
  const keys = ['APPLE_DEVELOPMENT_TEAM', 'APP_STORE_CONNECT_PRIVATE_KEY', 'CERTIFICATE_PRIVATE_KEY', 'APP_STORE_CONNECT_KEY_IDENTIFIER', 'APP_STORE_CONNECT_ISSUER_ID'];
  const env = { PATH: bin + ':/usr/bin:/bin', MOCK_HEAD_SHA: sha, CM_BRANCH: 'main', CM_COMMIT: sha, APPROVED_SHA: sha,
    BUNDLE_ID: bundle, APPROVED_BUILD_NUMBER: '7', ...Object.fromEntries(keys.map(key => [key, 'synthetic-secret'])) };
  const run = patch => {
    const inputs = { ...env, ...patch };
    for (const key of Object.keys(inputs)) if (inputs[key] === undefined) delete inputs[key];
    const result = Bun.spawnSync(['bash', resolve(root, 'native/scripts/ios-preflight.sh')], { cwd, env: inputs });
    const output = result.stdout.toString() + result.stderr.toString();
    expect(output).not.toContain('synthetic-secret');
    return { code: result.exitCode, output };
  };
  try {
    expect(run({})).toEqual({ code: 0, output: '' });
    for (const key of Object.keys(env).filter(key => !['PATH', 'MOCK_HEAD_SHA'].includes(key))) {
      expect(run({ [key]: undefined }).code).toBe(1);
      expect(run({ [key]: '' }).code).toBe(1);
    }
    for (const [patch, name] of [
      [{ CM_BRANCH: 'topic' }, 'CM_BRANCH'], [{ APPROVED_SHA: '0'.repeat(40) }, 'CM_COMMIT'],
      [{ CM_COMMIT: 'bad' }, 'CM_COMMIT'], [{ BUNDLE_ID: 'other' }, 'BUNDLE_ID'],
      ...['0', '-1', 'nan', '1.5'].map(APPROVED_BUILD_NUMBER => [{ APPROVED_BUILD_NUMBER }, 'APPROVED_BUILD_NUMBER']),
      [{ APPROVED_BUILD_NUMBER: undefined, PROJECT_BUILD_NUMBER: '37' }, 'APPROVED_BUILD_NUMBER'],
    ]) {
      const result = run(patch);
      expect(result.code).toBe(1);
      expect(result.output).toBe(name + '\n');
    }
    expect(run({ CHECK_LATEST_TESTFLIGHT: 'true' })).toEqual({ code: 1, output: 'APP_STORE_CONNECT_APP_ID\n' });
    expect(run({ CHECK_LATEST_TESTFLIGHT: 'true', APP_STORE_CONNECT_APP_ID: '123456789' })).toEqual({ code: 0, output: '' });
    expect(run({ MOCK_GIT_STATUS: ' M native/scripts/build.js' })).toEqual({ code: 1, output: 'DIRTY_WORKTREE\n' });
    mkdirSync(resolve(cwd, 'native/src-tauri/gen/apple'), { recursive: true });
    expect(run({})).toEqual({ code: 1, output: 'STALE_APPLE_PROJECT\n' });
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}, 30000);

test('export and signed identity require an unexpired distribution profile', () => {
  const team = 'TEST';
  const options = { method: 'app-store', teamID: team, manageAppVersionAndBuildNumber: false, provisioningProfiles: { [bundle]: 'fixture' } };
  checkOptions(options, team);
  for (const patch of [{ destination: 'upload' }, { method: 'enterprise' }, { teamID: 'wrong' }, { testFlightInternalTestingOnly: true }, { manageAppVersionAndBuildNumber: true }]) {
    expect(() => checkOptions({ ...options, ...patch }, team)).toThrow();
  }
  const signed = { 'application-identifier': `TEST.${bundle}`, 'com.apple.developer.team-identifier': team, 'beta-reports-active': true };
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

test.skipIf(process.platform === 'win32')('release staging verifies synthetic archives and writes a receipt', () => {
  const runStage = (patch = {}) => {
    const cwd = mkdtempSync(resolve(tmpdir(), 'garcon-stage-'));
    try {
      const bin = resolve(cwd, 'bin');
      const fixtures = resolve(cwd, 'fixtures');
      const archive = resolve(cwd, 'native/src-tauri/gen/apple/build/Test.xcarchive');
      const app = resolve(archive, 'Products/Applications/Garcon.app');
      const artifacts = resolve(cwd, 'native/artifacts');
      mkdirSync(bin, { recursive: true });
      mkdirSync(fixtures, { recursive: true });
      mkdirSync(app, { recursive: true });
      mkdirSync(resolve(archive, 'dSYMs/Garcon.app.dSYM'), { recursive: true });
      mkdirSync(resolve(cwd, 'native/scripts'), { recursive: true });
      mkdirSync(resolve(artifacts, 'ios-export'), { recursive: true });
      for (const name of ['ios-device.ts', 'verify-ios-release.ts']) {
        writeFileSync(resolve(cwd, 'native/scripts', name), read('native/scripts/' + name));
      }
      writeFileSync(resolve(cwd, 'package.json'), read('package.json'));
      writeFileSync(resolve(artifacts, 'ios-export/fixture.ipa'), 'synthetic ipa');
      for (const name of ['Info.plist', 'PrivacyInfo.xcprivacy', 'Assets.car', 'Garcon', 'embedded.mobileprovision']) {
        writeFileSync(resolve(app, name), 'synthetic');
      }
      const info = { CFBundleIdentifier: bundle, CFBundleShortVersionString: JSON.parse(read('package.json')).version,
        CFBundleExecutable: 'Garcon', CFBundleSupportedPlatforms: ['iPhoneOS'], MinimumOSVersion: '17.4',
        DTSDKName: 'iphoneos27.2', UIDeviceFamily: [1, 2], ITSAppUsesNonExemptEncryption: false, CFBundleVersion: '9' };
      const privacy = { NSPrivacyTracking: patch.invalidPrivacy === true, NSPrivacyTrackingDomains: [], NSPrivacyCollectedDataTypes: [],
        NSPrivacyAccessedAPITypes: [{ NSPrivacyAccessedAPIType: 'NSPrivacyAccessedAPICategoryFileTimestamp', NSPrivacyAccessedAPITypeReasons: ['C617.1'] }] };
      const compiled = [
        { Name: 'AppIcon', RenditionName: 'AppIcon-512@2x.png' },
        { Name: 'AppIcon', RenditionName: 'AppIcon-Dark-512@2x.png', Appearance: 'UIAppearanceDark' },
        { Name: 'AppIcon', RenditionName: 'AppIcon-Tinted-512@2x.png', Appearance: 'ISAppearanceTintable' },
      ];
      const grants = { 'application-identifier': `TEST.${bundle}`, 'com.apple.developer.team-identifier': 'TEST', 'beta-reports-active': true };
      const profile = { Entitlements: grants, TeamIdentifier: ['TEST'], ExpirationDate: '2099-01-01' };
      for (const [name, value] of Object.entries({ info, privacy, compiled, grants, profile })) {
        writeFileSync(resolve(fixtures, name + '.json'), JSON.stringify(value));
      }
      const script = (name, body) => writeFileSync(resolve(bin, name), '#!/usr/bin/env bash\nset -euo pipefail\n' + body + '\n', { mode: 0o755 });
      script('git', "printf '%s\\n' \"$CM_COMMIT\"");
      script('plutil', `case "\${@: -1}" in
*PrivacyInfo.xcprivacy) cat "$FIXTURES/privacy.json" ;;
*) cat "$FIXTURES/info.json" ;;
esac`);
      script('lipo', "printf 'arm64\\n'");
      script('xcrun', `case "$1" in
vtool) printf 'platform IOS\\n' ;;
assetutil) cat "$FIXTURES/compiled.json" ;;
--sdk) printf '27.2\\n' ;;
esac`);
      script('dwarfdump', "printf 'UUID: 12345678-1234-1234-1234-123456789abc (arm64)\\n'");
      script('codesign', `case "$1" in
--verify)
  if [[ -n "\${FAIL_PATH:-}" && "$*" == *"$FAIL_PATH"* ]]; then exit 1; fi
  ;;
-dv) printf 'Authority=Apple Distribution: Synthetic\\nTeamIdentifier=TEST\\n' >&2 ;;
-d) printf 'grants' ;;
esac`);
      script('security', "printf 'profile'");
      script('python3', `input=$(cat)
if [[ "$input" == profile ]]; then cat "$FIXTURES/profile.json"; else cat "$FIXTURES/grants.json"; fi`);
      script('ditto', `if [[ "$1" == -x ]]; then
  mkdir -p "$4/Payload"
  cp -R "$ARCHIVE_APP" "$4/Payload/Garcon.app"
else
  printf 'symbols' > "$5"
fi`);
      script('rustc', "printf 'rustc 1.99.1 (synthetic)\\n'");
      script('xcodebuild', "printf 'Xcode 27.2\\n'");
      script('nm', "printf '_stat\\n_fstat\\n'");
      if (patch.missingArchive) rmSync(resolve(cwd, 'native/src-tauri/gen/apple/build'), { recursive: true });
      if (patch.missingIpa) rmSync(resolve(artifacts, 'ios-export/fixture.ipa'));
      const env = { PATH: bin + ':/usr/bin:/bin', HOME: cwd, FIXTURES: fixtures, ARCHIVE_APP: app,
        CM_BUILD_DIR: cwd, CM_COMMIT: '1'.repeat(40), CM_BUILD_ID: 'cm-synthetic', APPROVED_BUILD_NUMBER: '9',
        APPLE_DEVELOPMENT_TEAM: 'TEST', ...patch };
      for (const key of ['invalidPrivacy', 'missingArchive', 'missingIpa']) delete env[key];
      const result = Bun.spawnSync([process.execPath, 'native/scripts/verify-ios-release.ts'], { cwd, env });
      const staged = resolve(artifacts, 'ios-release');
      return {
        code: result.exitCode,
        output: result.stdout.toString() + result.stderr.toString(),
        files: existsSync(staged) ? readdirSync(staged).sort() : [],
        receipt: existsSync(resolve(staged, 'receipt.json')) ? JSON.parse(readFileSync(resolve(staged, 'receipt.json'), 'utf8')) : null,
      };
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  };
  const happy = runStage();
  expect(happy.code, happy.output).toBe(0);
  expect(happy.files).toEqual(['Garcon.dSYM.zip', 'Garcon.ipa', 'receipt.json', 'undefined-symbols.txt']);
  expect(happy.receipt.buildId).toBe('cm-synthetic');
  expect(happy.receipt.build).toBe('9');
  expect(happy.receipt.hashes['Garcon.ipa']).toMatch(/^[a-f0-9]{64}$/);
  expect(happy.receipt.hashes['undefined-symbols.txt']).toMatch(/^[a-f0-9]{64}$/);
  for (const [patch, message] of [
    [{ FAIL_PATH: 'Products' }, 'Release tool failed'], [{ FAIL_PATH: 'Payload' }, 'Release tool failed'],
    [{ invalidPrivacy: true }, 'Invalid privacy manifest'], [{ APPROVED_BUILD_NUMBER: '10' }, 'Invalid build'],
    [{ missingArchive: true }, 'iOS release verification failed'], [{ missingIpa: true }, 'Expected exactly one matching release artifact'],
  ]) {
    const failed = runStage(patch);
    expect(failed.code, failed.output).toBe(1);
    expect(failed.output).toContain(message);
    expect(failed.files).toEqual([]);
  }
}, 30000);

test('device and privacy gates require App Store metadata and the declared timestamp reason', () => {
  const valid = { CFBundleIdentifier: bundle, CFBundleShortVersionString: JSON.parse(read('package.json')).version, CFBundleExecutable: 'Garcon',
    CFBundleSupportedPlatforms: ['iPhoneOS'], MinimumOSVersion: '17.4', DTSDKName: 'iphoneos27.2',
    UIDeviceFamily: [1, 2], ITSAppUsesNonExemptEncryption: false };
  validateDevice(valid, 'arm64', 'platform IOS');
  for (const patch of [{ CFBundleIdentifier: 'synthetic.other' }, { CFBundleShortVersionString: 'old' },
    { MinimumOSVersion: '17.3' }, { UIDeviceFamily: [1] }, { DTSDKName: 'iphoneos26.9' },
    { DTSDKName: 'iphonesimulator27.2' }, { CFBundleSupportedPlatforms: ['iPhoneSimulator'] },
    { ITSAppUsesNonExemptEncryption: true }, { ITSAppUsesNonExemptEncryption: undefined }]) {
    expect(() => validateDevice({ ...valid, ...patch }, 'arm64', 'platform IOS')).toThrow();
  }
  expect(() => validateDevice(valid, 'arm64', 'platform IOSSIMULATOR')).toThrow();
  expect(() => validateDevice(valid, 'x86_64', 'platform IOS')).toThrow();
  const privacy = { NSPrivacyTracking: false, NSPrivacyTrackingDomains: [], NSPrivacyCollectedDataTypes: [],
    NSPrivacyAccessedAPITypes: [{ NSPrivacyAccessedAPIType: 'NSPrivacyAccessedAPICategoryFileTimestamp', NSPrivacyAccessedAPITypeReasons: ['C617.1'] }] };
  validatePrivacyManifest(privacy);
  for (const patch of [{ NSPrivacyTracking: true }, { NSPrivacyTrackingDomains: ['example.com'] },
    { NSPrivacyCollectedDataTypes: [{}] }, { NSPrivacyAccessedAPITypes: [] },
    { NSPrivacyAccessedAPITypes: [{ NSPrivacyAccessedAPIType: 'NSPrivacyAccessedAPICategoryFileTimestamp', NSPrivacyAccessedAPITypeReasons: ['OTHER'] }] }]) {
    expect(() => validatePrivacyManifest({ ...privacy, ...patch })).toThrow();
  }
});

test('compiled asset catalogs require light dark and tinted AppIcon renditions', () => {
  const renditions = [
    { Name: 'AppIcon', RenditionName: 'AppIcon-512@2x.png' },
    { Name: 'AppIcon', RenditionName: 'AppIcon-Dark-512@2x.png', Appearance: 'UIAppearanceDark' },
    { Name: 'AppIcon', RenditionName: 'AppIcon-Tinted-512@2x.png', Appearance: 'ISAppearanceTintable' },
  ];
  validateCompiledIcons(renditions);
  for (const index of renditions.keys()) {
    expect(() => validateCompiledIcons(renditions.filter((_, candidate) => candidate !== index))).toThrow('AppIcon appearances');
  }
  expect(() => validateCompiledIcons([...renditions.slice(0, 2), { ...renditions[2], Appearance: 'UIAppearanceDark' }])).toThrow();
  expect(() => validateCompiledIcons([{ Name: 'Other', RenditionName: 'AppIcon-512@2x.png' }])).toThrow();
  expect(() => validateCompiledIcons({})).toThrow();
});

test('checkout verification rejects a missing root and resolves the approved real path', () => {
  const previous = { CM_BUILD_DIR: process.env.CM_BUILD_DIR, CM_COMMIT: process.env.CM_COMMIT };
  try {
    delete process.env.CM_BUILD_DIR;
    delete process.env.CM_COMMIT;
    expect(() => checkCheckout()).toThrow('Invalid checkout');
    process.env.CM_BUILD_DIR = root;
    process.env.CM_COMMIT = Bun.spawnSync(['git', 'rev-parse', 'HEAD'], { cwd: root }).stdout.toString().trim();
    expect(checkCheckout()).toBe(root);
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});

test('all opaque RGB appearance assets survive icon catalog repair', () => {
  const dir = mkdtempSync(resolve(tmpdir(), 'garcon-icon-catalog-'));
  try {
    const source = resolve(dir, 'src-tauri/icons/ios');
    const catalog = resolve(dir, 'src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset');
    mkdirSync(source, { recursive: true });
    mkdirSync(catalog, { recursive: true });
    for (const variant of iconVariants) {
      const pixels = new PNG({ width: 1024, height: 1024 });
      const [bgR, bgG, bgB] = variant.background;
      for (let offset = 0; offset < pixels.data.length; offset += 4) {
        pixels.data[offset] = bgR;
        pixels.data[offset + 1] = bgG;
        pixels.data[offset + 2] = bgB;
        pixels.data[offset + 3] = 255;
      }
      for (const [left, [r, g, b]] of [[300, variant.left], [500, variant.right]]) {
        for (let y = 300; y < 700; y++) {
          for (let x = left; x < left + 100; x++) {
            const offset = (y * 1024 + x) * 4;
            pixels.data[offset] = r;
            pixels.data[offset + 1] = g;
            pixels.data[offset + 2] = b;
            pixels.data[offset + 3] = 255;
          }
        }
      }
      validateIcon(pixels, variant);
      const bytes = PNG.sync.write(pixels, { colorType: 2 });
      expect(bytes[25]).toBe(2);
      expect(bytes.readUInt32BE(16)).toBe(1024);
      expect(bytes.readUInt32BE(20)).toBe(1024);
      writeFileSync(resolve(source, variant.filename), bytes);
    }
    const small = new PNG({ width: 20, height: 20 });
    small.data.fill(255);
    const smallBytes = PNG.sync.write(small, { colorType: 2 });
    writeFileSync(resolve(source, 'AppIcon-20x20@1x.png'), smallBytes);
    writeFileSync(resolve(catalog, 'AppIcon-20x20@1x.png'), smallBytes);
    writeFileSync(resolve(catalog, 'Contents.json'), JSON.stringify({ images: [
      { size: '1024x1024', filename: 'Legacy.png', idiom: 'ios-marketing' },
      { size: '20x20', filename: 'AppIcon-20x20@1x.png', idiom: 'iphone' },
    ] }));
    expect(() => checkIconCatalog(dir)).toThrow();
    syncIconCatalog(dir);
    checkIconCatalog(dir);
    const contents = JSON.parse(readFileSync(resolve(catalog, 'Contents.json'), 'utf8'));
    expect(contents.images).toEqual(iconVariants.map(variant => ({
      filename: variant.filename,
      idiom: 'universal',
      platform: 'ios',
      size: '1024x1024',
      ...(variant.appearances ? { appearances: variant.appearances } : {}),
    })));
    expect(readdirSync(catalog).filter(name => name.endsWith('.png')).sort()).toEqual(iconVariants.map(variant => variant.filename).sort());
    expect(readdirSync(source)).toContain('AppIcon-20x20@1x.png');
    syncIconCatalog(dir);
    checkIconCatalog(dir);
    contents.images[0].scale = '1x';
    writeFileSync(resolve(catalog, 'Contents.json'), JSON.stringify(contents));
    writeFileSync(resolve(catalog, 'AppIcon-20x20@1x.png'), smallBytes);
    expect(() => checkIconCatalog(dir)).toThrow();
    syncIconCatalog(dir);
    checkIconCatalog(dir);
  } finally {
    rmSync(dir, { recursive: true });
  }
});
