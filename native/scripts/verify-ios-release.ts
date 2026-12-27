import { createHash } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { version } from '../../package.json';
import { apple, checkCheckout, deviceApp, plist, run, sole, VerificationError } from './ios-device';

type Fields = Record<string, unknown>;
const bundle = 'com.garconcode.garcon';

export function checkOptions(options: Fields, team: string) {
  if (!team || !['app-store', 'app-store-connect'].includes(String(options.method))
    || (options.destination ?? 'export') !== 'export' || options.teamID !== team
    || options.manageAppVersionAndBuildNumber !== false || options.testFlightInternalTestingOnly
    || !(options.provisioningProfiles as Fields)?.[bundle]) throw new VerificationError('Invalid export options');
}

export function checkSigning(team: string, signed: Fields, profile: Fields, identity: string) {
  const grants = profile.Entitlements as Fields;
  if (!team || !identity.split('\n').includes('TeamIdentifier=' + team)
    || !/^Authority=(Apple Distribution|iPhone Distribution):/m.test(identity)
    || !Array.isArray(profile.TeamIdentifier) || profile.TeamIdentifier[0] !== team
    || !(Date.parse(String(profile.ExpirationDate)) > Date.now())
    || 'ProvisionedDevices' in profile || profile.ProvisionsAllDevices
    || !grants) throw new VerificationError('Invalid distribution identity or profile');
  for (const values of [signed, grants]) {
    if (values['beta-reports-active'] !== true || values['application-identifier'] !== team + '.' + bundle
      || values['com.apple.developer.team-identifier'] !== team || values['get-task-allow']
      || values['com.apple.developer.get-task-allow'] || values['com.apple.developer.testflight-internal-only']
      || values['aps-environment'] === 'development') throw new VerificationError('Invalid distribution entitlements');
  }
}

export function checkSymbols(binary: string, symbols: string) {
  const uuid = (value: string) => /^UUID: ([\da-f-]{36}) \(arm64\)/im.exec(value)?.[1].toLowerCase();
  if (!uuid(binary) || uuid(binary) !== uuid(symbols)) throw new VerificationError('Symbol UUID mismatch');
}

function decoded(command: string[]) {
  const input = Bun.spawnSync(command, { stderr: 'pipe' });
  if (input.exitCode !== 0) throw new VerificationError('Unable to read signing metadata');
  const filtered = Bun.spawnSync(['python3', '-I', '-c', `
import sys, plistlib, json, datetime
p = plistlib.loads(sys.stdin.buffer.read())
if "ExpirationDate" in p:
    dt = p["ExpirationDate"]
    p["ExpirationDate"] = (dt.replace(tzinfo=datetime.timezone.utc) if dt.tzinfo is None else dt.astimezone(datetime.timezone.utc)).isoformat()
    p = {k:p[k] for k in ("ExpirationDate","TeamIdentifier","Entitlements","ProvisionedDevices","ProvisionsAllDevices") if k in p}
print(json.dumps(p))
`], { stdin: input.stdout, stderr: 'pipe' });
  if (filtered.exitCode !== 0) throw new VerificationError('Invalid signing metadata');
  return JSON.parse(filtered.stdout.toString());
}

function verify(directory: string, symbols: string, team: string, build: string) {
  const { app, executable, info } = deviceApp(directory);
  if (!build || info.CFBundleVersion !== build || info.TestFlightInternalTestingOnly) throw new VerificationError('Invalid build');
  run('codesign', '--verify', '--deep', '--strict', app);
  const identity = Bun.spawnSync(['codesign', '-dv', '--verbose=4', app], { stderr: 'pipe' });
  if (identity.exitCode !== 0) throw new VerificationError('Missing signing identity');
  checkSigning(team, decoded(['codesign', '-d', '--entitlements', '-', '--xml', app]),
    decoded(['security', 'cms', '-D', '-i', resolve(app, 'embedded.mobileprovision')]), identity.stderr.toString());
  checkSymbols(run('dwarfdump', '--uuid', executable), symbols);
}

function stage(team: string) {
  const checkout = checkCheckout();
  const { APPROVED_BUILD_NUMBER: build, CM_COMMIT: sha } = process.env;
  if (!build || !/^[1-9][\d]*$/.test(build)) throw new VerificationError('Invalid build');
  const artifacts = resolve(checkout, 'native/artifacts');
  const archive = sole(resolve(apple, 'build'), '.xcarchive');
  const ipa = sole(resolve(artifacts, 'ios-export'), '.ipa');
  const temp = mkdtempSync(resolve(artifacts, '.verify-'));
  try {
    const symbols = run('dwarfdump', '--uuid', resolve(archive, 'dSYMs/Garcon.app.dSYM'));
    verify(resolve(archive, 'Products/Applications'), symbols, team, build);
    run('ditto', '-x', '-k', ipa, temp);
    verify(resolve(temp, 'Payload'), symbols, team, build);
    const output = resolve(temp, 'release');
    mkdirSync(output);
    copyFileSync(ipa, resolve(output, 'Garcon.ipa'));
    run('ditto', '-c', '-k', '--keepParent', resolve(archive, 'dSYMs'), resolve(output, 'Garcon.dSYM.zip'));
    writeFileSync(resolve(output, 'undefined-symbols.txt'), run('nm', '-u', resolve(archive, 'Products/Applications/Garcon.app/Garcon')) + '\n');
    const hashes = Object.fromEntries(['Garcon.ipa', 'Garcon.dSYM.zip', 'undefined-symbols.txt'].map(name =>
      [name, createHash('sha256').update(readFileSync(resolve(output, name))).digest('hex')]));
    const tools = { bun: Bun.version, rust: run('rustc', '--version'), xcode: run('xcodebuild', '-version'),
      sdk: run('xcrun', '--sdk', 'iphoneos', '--show-sdk-version') };
    writeFileSync(resolve(output, 'receipt.json'), JSON.stringify({
      sha, version, build, buildId: process.env.CM_BUILD_ID ?? null, tools, hashes,
    }, null, 2));
    renameSync(output, resolve(artifacts, 'ios-release'));
  } finally {
    rmSync(temp, { recursive: true });
  }
}

if (import.meta.main) {
  try {
    const team = process.env.APPLE_DEVELOPMENT_TEAM ?? '';
    if (Bun.argv[2] === '--options') checkOptions(plist(Bun.argv[3]), team);
    else stage(team);
  } catch (error) {
    console.error(error instanceof VerificationError ? error.message : 'iOS release verification failed');
    process.exit(1);
  }
}
