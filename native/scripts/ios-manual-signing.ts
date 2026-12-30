import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { apple, bundle, checkCheckout, run, sole } from './ios-device';

type Spec = { targets: Record<string, { type: string; platform: string }> };

export function manualSigning(spec: Spec, team: string, uuid: string) {
  if (!/^[A-Z0-9]{10}$/.test(team) || !/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(uuid)) throw new Error('Signing inputs');
  const names = Object.keys(spec.targets).filter(name =>
    spec.targets[name].platform === 'iOS' && spec.targets[name].type === 'application');
  if (names.length !== 1 || !/^[\w-]+_iOS$/.test(names[0])) throw new Error('Ambiguous target');
  const target = names[0];
  const release = {
    CODE_SIGN_STYLE: 'Manual', DEVELOPMENT_TEAM: team, CODE_SIGN_IDENTITY: 'Apple Distribution',
    PROVISIONING_PROFILE_SPECIFIER: uuid,
  };
  const overlay = { include: ['project.yml'], targets: { [target]: { settings: { configs: { release } } } } };
  const options = {
    method: 'app-store-connect', destination: 'export', teamID: team, signingStyle: 'manual',
    signingCertificate: release.CODE_SIGN_IDENTITY, provisioningProfiles: { [bundle]: uuid },
    manageAppVersionAndBuildNumber: false,
  };
  return { target, release, overlay, options };
}

if (import.meta.main) {
  try {
    checkCheckout();
    const spec = Bun.YAML.parse(readFileSync(resolve(apple, 'project.yml'), 'utf8')) as Spec;
    const { target, release, overlay, options } = manualSigning(spec,
      process.env.APPLE_DEVELOPMENT_TEAM ?? '', process.env.IOS_PROVISIONING_PROFILE_UUID ?? '');
    const file = resolve(apple, 'release.yml');
    writeFileSync(file, JSON.stringify(overlay), { flag: 'wx' });
    run('xcodegen', 'generate', '--spec', file);
    const settings = JSON.parse(run('xcodebuild', '-project', sole(apple, '.xcodeproj'), '-target', target,
      '-configuration', 'release', '-sdk', 'iphoneos', '-showBuildSettings', '-json'));
    const actual = settings.filter((entry: { target: string }) => entry.target === target);
    if (actual.length !== 1 || actual[0].buildSettings.PRODUCT_BUNDLE_IDENTIFIER !== bundle
      || Object.entries(release).some(([key, value]) => actual[0].buildSettings[key] !== value)) throw new Error('Signing settings');
    const plist = resolve(apple, 'export_options.plist');
    writeFileSync(plist, JSON.stringify(options), { flag: 'wx' });
    run('plutil', '-convert', 'xml1', plist);
  } catch {
    console.error('Manual signing configuration failed');
    process.exit(1);
  }
}
