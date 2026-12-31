import { createHash } from 'node:crypto';
import { expect, test } from 'bun:test';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { existsSync, mkdirSync, readFileSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { checkOptions, checkSigning } from '../scripts/verify-ios-release.ts';
import { checkCheckout, checkSymbols, root, sole, validateCompiledIcons, validateDevice, validatePrivacyManifest } from '../scripts/ios-device.ts';
import { checkIconCatalog, iconVariants } from '../scripts/ios-app.js';

const read = path => readFileSync(resolve(root, path), 'utf8');
const bundle = 'com.garconcode.garcon';
const secretKeys = ['APPLE_API_KEY', 'APPLE_API_ISSUER', 'APPLE_API_KEY_PATH', 'IOS_CERTIFICATE',
  'IOS_CERTIFICATE_PASSWORD', 'IOS_MOBILE_PROVISION', 'APP_STORE_CONNECT_PRIVATE_KEY', 'APP_STORE_CONNECT_KEY_IDENTIFIER', 'APP_STORE_CONNECT_ISSUER_ID', 'CERTIFICATE_PRIVATE_KEY'];
const secretCheck = `for key in ${secretKeys.join(' ')}; do
  if printenv "$key" >/dev/null; then exit 1; fi
done`;

function withTempDir(run) {
  const cwd = realpathSync(mkdtempSync(resolve(tmpdir(), 'garcon-ios-')));
  try {
    return run(cwd);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

function writeStub(directory, name, body) {
  writeFileSync(resolve(directory, name), '#!/usr/bin/env bash\nset -euo pipefail\n' + body + '\n', { mode: 0o755 });
}

function buildEnv(cwd, patch) {
  const env = { PATH: resolve(cwd, 'bin') + ':/usr/bin:/bin', HOME: cwd, TMPDIR: cwd, ...patch };
  return Object.fromEntries(Object.entries(env).filter(([, value]) => value !== undefined));
}

function makeDeviceInfo() {
  return { UIApplicationSceneManifest: { UIApplicationSupportsMultipleScenes: true },
    UIApplicationSupportsIndirectInputEvents: true,
    CFBundleIdentifier: bundle, CFBundleShortVersionString: JSON.parse(read('package.json')).version,
    CFBundleExecutable: 'Garcon', CFBundleSupportedPlatforms: ['iPhoneOS'], MinimumOSVersion: '17.4',
    DTSDKName: 'iphoneos27.2', UIDeviceFamily: [1, 2], ITSAppUsesNonExemptEncryption: false, CFBundleVersion: '9' };
}

function makePrivacy() {
  return { NSPrivacyTracking: false, NSPrivacyTrackingDomains: [], NSPrivacyCollectedDataTypes: [],
    NSPrivacyAccessedAPITypes: [{ NSPrivacyAccessedAPIType: 'NSPrivacyAccessedAPICategoryFileTimestamp', NSPrivacyAccessedAPITypeReasons: ['C617.1'] }] };
}

function makeCompiledIcons() {
  return [
    { Name: 'AppIcon', RenditionName: 'AppIcon-512@2x.png' },
    { Name: 'AppIcon', RenditionName: 'AppIcon-Dark-512@2x.png', Appearance: 'UIAppearanceDark' },
    { Name: 'AppIcon', RenditionName: 'AppIcon-Tinted-512@2x.png', Appearance: 'ISAppearanceTintable' },
  ];
}

function makeSigning() {
  const team = 'TEST';
  const signed = { 'application-identifier': `${team}.${bundle}`, 'com.apple.developer.team-identifier': team, 'beta-reports-active': true };
  const profile = { Entitlements: signed, TeamIdentifier: [team], ExpirationDate: '2099-01-01' };
  return { team, signed, profile, identity: 'TeamIdentifier=TEST\nAuthority=Apple Distribution: Synthetic' };
}

test('release preparation pins tools and stays compatible with macOS Bash', () => {
  const prepare = read('native/scripts/ios-prepare.sh');
  expect(prepare).toContain('bun-v1.4.3');
  expect(prepare).toContain('XcodeGen/releases/download/2.49.1');
  expect(prepare.match(/download https:\S+ [a-f0-9]{64} /g)?.length).toBe(2);
  expect(prepare).not.toMatch(/brew|libimobiledevice|rustup|tauri|test:host/);
  for (const script of [prepare, read('native/scripts/ios-archive.sh')]) {
    expect(script).not.toMatch(/\b(?:mapfile|readarray)\b|declare\s+-A|\$\{#\w+\[@\]\}|\w+=\(\s*\)/);
  }
});

test.skipIf(process.platform === 'win32')('prepare installs only missing pinned tools and exports through each CI contract', () => {
  const runCase = ({
    bun = false, xcodegen = false,
    operator = false, github = false, checksum, xcode = '27.2',
  }) => withTempDir(cwd => {
    const bin = resolve(cwd, 'bin');
    const fixtures = resolve(cwd, 'fixtures');
    mkdirSync(bin, { recursive: true });
    mkdirSync(fixtures, { recursive: true });
    mkdirSync(resolve(cwd, 'native/scripts'), { recursive: true });
    writeFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), read('native/scripts/ios-prepare.sh'));
    writeStub(fixtures, 'bun', `if [[ "$#" -gt 0 && "$1" == --version ]]; then printf '1.4.3\\n'; exit 0; fi
printf '%s\\n' "$*" >> "$CALL_LOG"`);
    writeStub(fixtures, 'xcodegen', `if [[ "$#" -gt 0 && "$1" == --version ]]; then printf 'Version: 2.49.1\\n'; fi`);
    for (const [installed, name] of [[bun, 'bun'], [xcodegen, 'xcodegen']]) {
      if (installed) writeFileSync(resolve(bin, name), readFileSync(resolve(fixtures, name)), { mode: 0o755 });
      else writeStub(bin, name, 'exit 1');
    }
    writeStub(bin, 'xcodebuild', `${secretCheck}
printf 'Xcode ${xcode}\\nBuild version 1234\\n'`);
    writeStub(bin, 'xcrun', "printf '27.2\\n'");
    if (!checksum) writeStub(bin, 'shasum', 'exit 0');
    writeStub(bin, 'curl', `output=''
while [[ "$#" -gt 0 ]]; do
  if [[ "$1" == -o ]]; then output=$2; shift 2; else shift; fi
done
printf 'download=%s\\n' "$output" >> "$CALL_LOG"
  printf 'synthetic-archive\\n' > "$output"`);
    writeStub(bin, 'ditto', `destination=\${@: -1}
printf 'extract=%s\\n' "$destination" >> "$CALL_LOG"
if [[ "$destination" == */bun ]]; then
  mkdir -p "$destination/bun-darwin-aarch64"
  cp "$FIXTURES/bun" "$destination/bun-darwin-aarch64/bun"
else
  mkdir -p "$destination/xcodegen/bin"
  cp "$FIXTURES/xcodegen" "$destination/xcodegen/bin/xcodegen"
fi`);
    const log = resolve(cwd, 'calls.log');
    const releaseEnv = resolve(cwd, 'release.env');
    const githubPath = resolve(cwd, 'github.path');
    for (const path of [log, releaseEnv, githubPath]) writeFileSync(path, '');
    const env = buildEnv(cwd, { CALL_LOG: log, FIXTURES: fixtures,
      ...Object.fromEntries(secretKeys.map(key => [key, 'synthetic-secret'])) });
    if (operator) env.RELEASE_ENV = releaseEnv;
    if (github) env.GITHUB_PATH = githubPath;
    const result = Bun.spawnSync(['bash', 'native/scripts/ios-prepare.sh'], { cwd, env });
    if (checksum) {
      expect(result.exitCode).toBe(1);
      expect(result.stderr.toString()).toContain('checksum did NOT match');
      expect(result.stderr.toString()).toContain('TOOL_CHECKSUM');
      const calls = readFileSync(log, 'utf8').trim().split('\n');
      expect(calls).toHaveLength(1);
      expect(calls[0]).toStartWith('download=');
      expect(calls[0]).toEndWith('/' + checksum);
      return;
    }
    expect(result.stderr.toString(), result.stdout.toString() + result.stderr.toString()).toBe('');
    expect(result.exitCode).toBe(0);
    return {
      calls: readFileSync(log, 'utf8'),
      releaseEnv: readFileSync(releaseEnv, 'utf8'),
      githubPath: readFileSync(githubPath, 'utf8'),
    };
  });
  runCase({ checksum: 'bun.zip' });
  runCase({ checksum: 'xcodegen.zip', bun: true });
  runCase({ xcode: '27', bun: true, xcodegen: true });
  const fresh = runCase({ operator: true });
  expect(fresh.calls.match(/download=/g)).toHaveLength(2);
  expect(fresh.calls).toContain('install --frozen-lockfile');
  expect(fresh.calls).toContain('release:check');
  expect(fresh.calls).toContain('--cwd native test');
  expect(fresh.calls).toEndWith('native/scripts/ios-generate.ts\n');
  expect(fresh.releaseEnv).toMatch(/^PATH=.+\n$/);
  const installed = runCase({ bun: true, xcodegen: true, operator: true });
  expect(installed.calls).not.toContain('download=');
  expect(installed.releaseEnv).toMatch(/^PATH=.+\n$/);
  const github = runCase({ bun: true, github: true });
  expect(github.calls.match(/download=/g)).toHaveLength(1);
  expect(github.calls).toContain('xcodegen.zip');
  expect(github.releaseEnv).toBe('');
  expect(github.githubPath).toMatch(/^\/.*\/xcodegen\/xcodegen\/bin\n$/);
  expect(github.githubPath).not.toContain('PATH=');
}, 30000);

test.skipIf(process.platform === 'win32')('guest proves success before rejecting each invalid input without running later commands', () => withTempDir(parent => {
  const cwd = resolve(parent, 'garcon');
  mkdirSync(cwd);
  const git = (...args) => {
    const result = Bun.spawnSync(['git', '-C', cwd, ...args]);
    expect(result.exitCode, result.stderr.toString()).toBe(0);
    return result.stdout.toString().trim();
  };
  git('init', '--initial-branch=main');
  git('config', 'user.name', 'Synthetic');
  git('config', 'user.email', 'synthetic@example.invalid');
  git('config', 'commit.gpgsign', 'false');
  const bin = resolve(cwd, 'bin');
  mkdirSync(bin, { recursive: true });
  const log = resolve(parent, 'calls.log');
  const releaseEnv = resolve(parent, 'release.env');
  writeStub(bin, 'bun', "printf '%s\\n' \"$*\" >> \"$CALL_LOG\"");
  mkdirSync(resolve(cwd, 'native/scripts'), { recursive: true });
  writeFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), `printf 'PREPARE_LATER\\n' >> "$CALL_LOG"
printf 'PATH=%s\\n' "$PWD/bin:/usr/bin:/bin" >> "$RELEASE_ENV"
`);
  writeFileSync(resolve(cwd, '.gitignore'), 'native/ios/Garcon.xcodeproj/\nnative/ios/build/\n');
  git('add', '.');
  git('commit', '-m', 'Synthetic fixture');
  const sha = git('rev-parse', 'HEAD');
  git('update-ref', 'refs/remotes/origin/main', 'HEAD');
  const base = buildEnv(cwd, { CALL_LOG: log });
  let goodRelease = '';
  const run = (phase, build = '9', release = goodRelease) => {
    if (phase === 'prepare') rmSync(releaseEnv, { force: true });
    else writeFileSync(releaseEnv, release);
    writeFileSync(log, '');
    const result = Bun.spawnSync(['bash', resolve(root, 'native/scripts/ios-guest.sh'), phase, sha, build, 'synthetic-run'],
      { cwd, env: base });
    return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), log: readFileSync(log, 'utf8') };
  };
  const prepare = run('prepare');
  expect(prepare.code, prepare.output).toBe(0);
  expect(prepare.log).toContain('PREPARE_LATER');
  goodRelease = readFileSync(releaseEnv, 'utf8');
  const archive = run('archive');
  expect(archive.code, archive.output).toBe(0);
  expect(archive.log).toContain('ios-seal.ts');
  const rejects = (...input) => {
    const result = run(...input);
    expect(result.code).toBe(1);
    expect(result.log).toBe('');
  };
  writeFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), readFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), 'utf8') + '\n');
  rejects('prepare');
  git('restore', '.');
  mkdirSync(resolve(cwd, 'native/ios'), { recursive: true });
  writeFileSync(resolve(cwd, 'native/ios/New.swift'), '');
  rejects('prepare');
  rmSync(resolve(cwd, 'native/ios/New.swift'));
  mkdirSync(resolve(cwd, 'native/ios/Garcon.xcodeproj'), { recursive: true });
  rejects('prepare');
  rmSync(resolve(cwd, 'native/ios/Garcon.xcodeproj'), { recursive: true });
  mkdirSync(resolve(cwd, 'native/ios/build'), { recursive: true });
  rejects('prepare');
  rmSync(resolve(cwd, 'native/ios/build'), { recursive: true });
  rejects('prepare', '0');
  rejects('archive', '0');
  for (const release of [goodRelease + 'EXTRA=value\n', 'EXTRA=value\n', 'PATH=\n']) rejects('archive', '9', release);
  writeFileSync(resolve(cwd, '.git/index'), 'garbage');
  for (const phase of ['archive', 'prepare']) rejects(phase);
  git('read-tree', 'HEAD');
  writeFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), readFileSync(resolve(cwd, 'native/scripts/ios-prepare.sh'), 'utf8') + '\n');
  rejects('archive');
}), 30000);

test.skipIf(process.platform === 'win32')('archive stubs cover signing modes secret scrubbing and post-archive checks', () => {
  const runCase = (overrides = {}) => withTempDir(cwd => {
    const bin = resolve(cwd, 'bin');
    mkdirSync(bin, { recursive: true });
    const log = resolve(cwd, 'calls.log');
    writeFileSync(log, '');
    writeStub(bin, 'bun', `${secretCheck}
printf 'bun=%s team=%s\\n' "$*" "$APPLE_DEVELOPMENT_TEAM" >> "$CALL_LOG"`);
    writeStub(bin, 'xcodebuild', `${secretCheck}
if [[ "$1" == archive ]]; then
  printf '%s\\n' "$*" >> "$CALL_LOG"
  mkdir -p native/ios/build/Garcon.xcarchive
  exit 0
fi
if [[ "$1" != -exportArchive || "$2" != -archivePath || "$3" != native/ios/build/Garcon.xcarchive \
  || "$4" != -exportOptionsPlist || "$5" != native/ios/export_options.plist \
  || "$6" != -exportPath || "$7" != "$RELEASE_BUILD_DIR/native/artifacts/ios-export" ]]; then exit 1; fi
printf 'export team=%s\\n' "$APPLE_DEVELOPMENT_TEAM" >> "$CALL_LOG"`);
    const env = buildEnv(cwd, {
      CALL_LOG: log, RELEASE_BUILD_DIR: cwd, APPROVED_BUILD_NUMBER: '9',
      IOS_PROVISIONING_PROFILE_UUID: 'synthetic', APPLE_DEVELOPMENT_TEAM: 'TEST',
      ...Object.fromEntries(secretKeys.map(key => [key, 'synthetic-secret-value'])), ...overrides,
    });
    const result = Bun.spawnSync(['bash', resolve(root, 'native/scripts/ios-archive.sh')], { cwd, env });
    return { code: result.exitCode, output: result.stdout.toString() + result.stderr.toString(), log: readFileSync(log, 'utf8') };
  });
  const result = runCase();
  expect(result.code, result.output).toBe(0);
  expect(result.log).toContain('ios-manual-signing.ts');
  expect(result.log).toContain('verify-ios-release.ts --options');
  expect(result.log).toContain('archive -project native/ios/Garcon.xcodeproj -scheme Garcon -configuration release -destination generic/platform=iOS -archivePath native/ios/build/Garcon.xcarchive CURRENT_PROJECT_VERSION=9');
  expect(result.log).toEndWith('export team=TEST\nbun=native/scripts/verify-ios-release.ts team=TEST\n');
  for (const patch of [{ IOS_PROVISIONING_PROFILE_UUID: '' }, { APPLE_DEVELOPMENT_TEAM: '' }]) {
    expect(runCase(patch).code).toBe(1);
  }
}, 30000);

test('export and signed identity require an unexpired distribution profile', () => {
  const { team, signed, profile, identity } = makeSigning();
  const options = { method: 'app-store', teamID: team, manageAppVersionAndBuildNumber: false, provisioningProfiles: { [bundle]: 'fixture' } };
  checkOptions(options, team);
  for (const patch of [{ destination: 'upload' }, { method: 'enterprise' }, { teamID: 'wrong' }, { testFlightInternalTestingOnly: true }, { manageAppVersionAndBuildNumber: true }]) {
    expect(() => checkOptions({ ...options, ...patch }, team)).toThrow();
  }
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
  withTempDir(dir => {
    expect(() => sole(dir, '.ipa')).toThrow();
    for (const name of ['one.ipa', 'two.ipa']) writeFileSync(resolve(dir, name), '');
    expect(() => sole(dir, '.ipa')).toThrow();
  });
});

test.skipIf(process.platform === 'win32')('release staging verifies synthetic archives and writes a receipt', () => {
  const runStage = (patch = {}) => withTempDir(cwd => {
    const bin = resolve(cwd, 'bin');
    const fixtures = resolve(cwd, 'fixtures');
    const archive = resolve(cwd, 'native/ios/build/Test.xcarchive');
    const uuidCalls = resolve(cwd, 'uuid-calls');
    writeFileSync(uuidCalls, '');
    const app = resolve(archive, 'Products/Applications/Garcon.app');
    const artifacts = resolve(cwd, 'native/artifacts');
    mkdirSync(bin, { recursive: true });
    mkdirSync(fixtures, { recursive: true });
    mkdirSync(app, { recursive: true });
    const dwarf = resolve(archive, 'dSYMs/Garcon.app.dSYM/Contents/Resources/DWARF');
    mkdirSync(dwarf, { recursive: true });
    if (!patch.missingDwarf) writeFileSync(resolve(dwarf, 'Garcon'), 'synthetic');
    mkdirSync(resolve(cwd, 'native/scripts'), { recursive: true });
    mkdirSync(resolve(artifacts, 'ios-export'), { recursive: true });
    for (const name of ['ios-device.ts', 'verify-ios-release.ts']) {
      writeFileSync(resolve(cwd, 'native/scripts', name), read('native/scripts/' + name));
    }
    writeFileSync(resolve(cwd, 'package.json'), read('package.json'));
    writeFileSync(resolve(artifacts, 'ios-export/fixture.ipa'), 'synthetic ipa');
    for (const name of ['Info.plist', 'PrivacyInfo.xcprivacy', 'Assets.car', 'Garcon', 'embedded.mobileprovision', 'bridge.js']) {
      writeFileSync(resolve(app, name), 'synthetic');
    }
    const info = makeDeviceInfo();
    const privacy = { ...makePrivacy(), NSPrivacyTracking: patch.invalidPrivacy === true };
    const compiled = makeCompiledIcons();
    const { signed: grants, profile } = makeSigning();
    for (const [name, value] of Object.entries({ info, privacy, compiled, grants, profile })) {
      writeFileSync(resolve(fixtures, name + '.json'), JSON.stringify(value));
    }
    writeStub(bin, 'git', "printf '%s\\n' \"$RELEASE_COMMIT\"");
    writeStub(bin, 'plutil', `case "\${@: -1}" in
*PrivacyInfo.xcprivacy) cat "$FIXTURES/privacy.json" ;;
*) cat "$FIXTURES/info.json" ;;
esac`);
    writeStub(bin, 'otool', `[[ "$#" == 2 && "$1" == -L && "$2" == */Garcon.app/Garcon ]] || exit 1
if [[ "\${MISSING_FRAMEWORK:-}" != true ]]; then
  printf '/System/Library/Frameworks/GameController.framework/GameController (compatibility version 1.0.0)\\n'
fi`);
    writeStub(bin, 'lipo', "printf 'arm64\\n'");
    writeStub(bin, 'xcrun', `case "$1" in
swiftc) echo Swift ;;
vtool) printf 'platform IOS\\n' ;;
assetutil) cat "$FIXTURES/compiled.json" ;;
--sdk) printf '27.2\\n' ;;
esac`);
    writeStub(bin, 'dwarfdump', `if [[ -n "\${IPA_UUID:-}" && "\${2:-}" == */Payload/Garcon.app/Garcon ]]; then
  printf '%s\\n' "$2" >> "$UUID_CALLS"
  printf 'UUID: %s (arm64)\\n' "$IPA_UUID"
elif [[ "\${2:-}" == "$DWARF_BINARY" && -n "\${DWARF_UUID:-}" ]]; then
  printf 'UUID: %s (arm64)\\n' "$DWARF_UUID"
else
  printf 'UUID: 12345678-1234-1234-1234-123456789abc (arm64)\\n'
fi`);
    writeStub(bin, 'codesign', `case "$1" in
--verify)
  if [[ -n "\${FAIL_PATH:-}" && "$*" == *"$FAIL_PATH"* ]]; then exit 1; fi
  ;;
-dv) printf 'Authority=Apple Distribution: Synthetic\\nTeamIdentifier=TEST\\n' >&2 ;;
-d) printf 'grants' ;;
esac`);
    writeStub(bin, 'security', "printf 'profile'");
    writeStub(bin, 'python3', `input=$(cat)
if [[ "$input" == profile ]]; then cat "$FIXTURES/profile.json"; else cat "$FIXTURES/grants.json"; fi`);
    writeStub(bin, 'ditto', `if [[ "$1" == -x ]]; then
  mkdir -p "$4/Payload"
  cp -R "$ARCHIVE_APP" "$4/Payload/Garcon.app"
  if [[ -f missing-archive-bridge ]]; then printf 'synthetic' > "$4/Payload/Garcon.app/bridge.js"; fi
  if [[ -f missing-ipa-bridge ]]; then rm -f "$4/Payload/Garcon.app/bridge.js"; fi
else
  printf 'symbols' > "$5"
fi`);
    writeStub(bin, 'xcodegen', 'echo 2.49.1');
    writeStub(bin, 'xcodebuild', "printf 'Xcode 27.2\\n'");
    writeStub(bin, 'nm', `if [[ "$#" == 1 && "$1" == "$DWARF_BINARY" ]]; then echo "\${SYMBOLS-0000000100004000 t _\\\$s6Garcon5SceneV}"; exit 0; fi
if [[ "$#" != 2 || "$1" != -u || "$2" != "$ARCHIVE_APP/Garcon" ]]; then exit 1; fi
if [[ "\${FAIL_NM:-false}" == true ]]; then exit 1; fi
printf '_stat\\n_fstat\\n'`);
    if (patch.missingArchive) rmSync(resolve(cwd, 'native/ios/build'), { recursive: true });
    if (patch.missingIpa) rmSync(resolve(artifacts, 'ios-export/fixture.ipa'));
    if (patch.missingArchiveBridge) {
      rmSync(resolve(app, 'bridge.js'));
      writeFileSync(resolve(cwd, 'missing-archive-bridge'), 'true');
    }
    if (patch.missingIpaBridge) writeFileSync(resolve(cwd, 'missing-ipa-bridge'), 'true');
    const env = buildEnv(cwd, { FIXTURES: fixtures, ARCHIVE_APP: app, DWARF_BINARY: resolve(dwarf, 'Garcon'),
      RELEASE_BUILD_DIR: cwd, RELEASE_COMMIT: '1'.repeat(40), RELEASE_BUILD_ID: 'synthetic-run', APPROVED_BUILD_NUMBER: '9',
      APPLE_DEVELOPMENT_TEAM: 'TEST', UUID_CALLS: uuidCalls, ...patch });
    for (const key of ['invalidPrivacy', 'missingDwarf', 'missingArchive', 'missingIpa']) delete env[key];
    const result = Bun.spawnSync([process.execPath, 'native/scripts/verify-ios-release.ts'], { cwd, env });
    const staged = resolve(artifacts, 'ios-release');
    expect(readdirSync(artifacts).filter(name => name.startsWith('.verify-'))).toEqual([]);
    if (result.exitCode !== 0) expect(existsSync(staged)).toBe(false);
    return {
      code: result.exitCode,
      output: result.stdout.toString() + result.stderr.toString(),
      files: existsSync(staged) ? readdirSync(staged).sort() : [],
      receipt: existsSync(resolve(staged, 'receipt.json')) ? JSON.parse(readFileSync(resolve(staged, 'receipt.json'), 'utf8')) : null,
      uuidCalls: readFileSync(uuidCalls, 'utf8'),
    };
  });
  const acceptedSymbols = ['__ZN3foo3barEv', '_ReadConfig', '_RegisterThing']
    .map(symbol => '0000000100004010 T ' + symbol).join('\n');
  const happy = runStage({ SYMBOLS: '0000000100004000 t _$s6Garcon5SceneV\n' + acceptedSymbols });
  expect(happy.code, happy.output).toBe(0);
  expect(happy.files).toEqual(['Garcon.dSYM.zip', 'Garcon.ipa', 'receipt.json', 'undefined-symbols.txt']);
  expect(happy.receipt.buildId).toBe('synthetic-run');
  expect(happy.receipt.build).toBe('9');
  const digest = data => createHash('sha256').update(data).digest('hex');
  expect(happy.receipt.hashes).toEqual({
    'Garcon.ipa': digest('synthetic ipa'),
    'Garcon.dSYM.zip': digest('symbols'),
    'undefined-symbols.txt': digest('_stat\n_fstat\n'),
  });
  for (const [patch, message] of [
    [{ FAIL_PATH: 'Products' }, 'codesign failed'], [{ FAIL_PATH: 'Payload' }, 'codesign failed'],
    [{ MISSING_FRAMEWORK: 'true' }, 'Missing GameController linkage'],
    [{ missingDwarf: true }, 'Missing Garcon dSYM DWARF binary'],
    [{ FAIL_NM: 'true' }, 'nm failed'],
    ...['', '                 U _$s6Garcon5SceneV'].map(SYMBOLS => [{ SYMBOLS }, 'Missing Garcon symbols']),
    ...['_rust_begin_unwind', '___rust_alloc', '___rust_dealloc', '_rust_panic',
      '__RNvCs1234_4core3foo', '__ZN4core9panicking9panic_fmt17h1234567890abcdefE',
      '__ZN60_$LT$alloc..string..String$u20$as$u20$core..fmt..Display$GT$3fmt17h1234567890abcdefE'].map(symbol => [
      { SYMBOLS: '0000000100004000 t _$s6Garcon5SceneV\n0000000100004010 T ' + symbol }, 'Unexpected Rust or Tauri symbols']),
    [{ DWARF_UUID: '12345678-1234-1234-1234-123456789def' }, 'Symbol UUID mismatch'],
    [{ IPA_UUID: '12345678-1234-1234-1234-123456789def' }, 'Symbol UUID mismatch'],
    [{ invalidPrivacy: true }, 'Invalid privacy manifest'], [{ APPROVED_BUILD_NUMBER: '10' }, 'Invalid build'],
    [{ missingArchive: true }, 'iOS release verification failed'], [{ missingIpa: true }, 'Expected exactly one matching release artifact'],
    [{ missingArchiveBridge: 'true' }, 'Missing native bridge'], [{ missingIpaBridge: 'true' }, 'Missing native bridge'],
  ]) {
    const failed = runStage(patch);
    expect(failed.code, failed.output).toBe(1);
    expect(failed.output).toContain(message);
    expect(failed.files).toEqual([]);
    if (patch.IPA_UUID) expect(failed.uuidCalls).toContain('/Payload/Garcon.app/Garcon');
  }
}, 30000);

test('device and privacy gates require App Store metadata and the declared timestamp reason', () => {
  const valid = makeDeviceInfo();
  validateDevice(valid, 'arm64', 'platform IOS');
  for (const patch of [{ UIApplicationSceneManifest: undefined },
    { UIApplicationSceneManifest: { UIApplicationSupportsMultipleScenes: false } },
    { UIApplicationSceneManifest: { UIApplicationSupportsMultipleScenes: true, UISceneConfigurations: {} } },
    { UIApplicationSupportsIndirectInputEvents: false }, { CFBundleIdentifier: 'synthetic.other' }, { CFBundleShortVersionString: 'old' },
    { MinimumOSVersion: '17.3' }, { UIDeviceFamily: [1] }, { DTSDKName: 'iphoneos26.9' },
    { DTSDKName: 'iphonesimulator27.2' }, { CFBundleSupportedPlatforms: ['iPhoneSimulator'] },
    { ITSAppUsesNonExemptEncryption: true }, { ITSAppUsesNonExemptEncryption: undefined }]) {
    expect(() => validateDevice({ ...valid, ...patch }, 'arm64', 'platform IOS')).toThrow();
  }
  expect(() => validateDevice(valid, 'arm64', 'platform IOSSIMULATOR')).toThrow();
  expect(() => validateDevice(valid, 'x86_64', 'platform IOS')).toThrow();
  const privacy = makePrivacy();
  validatePrivacyManifest(privacy);
  for (const patch of [{ NSPrivacyTracking: true }, { NSPrivacyTrackingDomains: ['example.com'] },
    { NSPrivacyCollectedDataTypes: [{}] }, { NSPrivacyAccessedAPITypes: [] },
    { NSPrivacyAccessedAPITypes: [{ NSPrivacyAccessedAPIType: 'NSPrivacyAccessedAPICategoryFileTimestamp', NSPrivacyAccessedAPITypeReasons: ['OTHER'] }] }]) {
    expect(() => validatePrivacyManifest({ ...privacy, ...patch })).toThrow();
  }
});

test('compiled asset catalogs require light dark and tinted AppIcon renditions', () => {
  const renditions = makeCompiledIcons();
  validateCompiledIcons(renditions);
  for (const index of renditions.keys()) {
    expect(() => validateCompiledIcons(renditions.filter((_, candidate) => candidate !== index))).toThrow('AppIcon appearances');
  }
  expect(() => validateCompiledIcons([...renditions.slice(0, 2), { ...renditions[2], Appearance: 'UIAppearanceDark' }])).toThrow();
  expect(() => validateCompiledIcons([{ Name: 'Other', RenditionName: 'AppIcon-512@2x.png' }])).toThrow();
  expect(() => validateCompiledIcons({})).toThrow();
});

test('checkout verification rejects a missing root and resolves the approved real path', () => {
  const previous = { RELEASE_BUILD_DIR: process.env.RELEASE_BUILD_DIR, RELEASE_COMMIT: process.env.RELEASE_COMMIT };
  try {
    delete process.env.RELEASE_BUILD_DIR;
    delete process.env.RELEASE_COMMIT;
    expect(() => checkCheckout()).toThrow('Invalid checkout');
    process.env.RELEASE_BUILD_DIR = root;
    process.env.RELEASE_COMMIT = Bun.spawnSync(['git', 'rev-parse', 'HEAD'], { cwd: root }).stdout.toString().trim();
    expect(checkCheckout()).toBe(root);
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
});

test('tracked Swift icon catalog contains all three Jade variants', () => {
  checkIconCatalog(resolve(root, 'native'));
  expect(iconVariants).toHaveLength(3);
});

test('disposable guest checks keychain access and restores release permissions before building', () => {
  const signing = read('native/scripts/ios-signing.py');
  for (const token of ['set-key-partition-list', '/usr/bin/codesign', 'delete-keychain', 'cleanup.callback(profile.unlink)',
    'UserData/Provisioning Profiles', "'/usr/bin/security', '-i'", 'pass_fds=', 'finally:']) expect(signing).toContain(token);
  expect(signing.indexOf("run('/usr/bin/codesign'")).toBeLessThan(signing.indexOf('ios-archive.sh'));
  const guest = read('native/scripts/ios-guest.sh');
  expect(guest).not.toMatch(/^\[\[/m);
  expect(guest).toContain('/opt/homebrew/bin:/usr/local/bin');
  expect(guest).toContain('RELEASE_BUILD_ID=$4');
  expect(guest).toContain('TMPDIR=/var/tmp');
  const archive = read('native/scripts/ios-archive.sh');
  expect(archive.indexOf('umask 022')).toBeGreaterThan(archive.indexOf('umask 077'));
  expect(archive.indexOf('umask 022')).toBeLessThan(archive.indexOf('xcodebuild archive'));
});
