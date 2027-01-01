import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { lstat, mkdir, open } from 'node:fs/promises';
import { basename, relative, resolve } from 'node:path';

const root = resolve(import.meta.dir, '..');

export const targets = {
  'x86_64-unknown-linux-gnu': { formats: ['deb', 'appimage'], runtime: 'Linux synthetic WebView smoke', blockers: ['Package signing and update policy', 'Real Garcon workflow qualification'] },
  'x86_64-pc-windows-msvc': { formats: ['nsis'], runtime: 'Build only; interaction unverified', blockers: ['Authenticode certificate and timestamping', 'Windows interaction qualification', 'Update policy'] },
  'aarch64-apple-darwin': { formats: ['dmg'], runtime: 'Build only; interaction unverified', blockers: ['Developer ID signing and notarization', 'macOS interaction qualification', 'Update policy'] },
  'x86_64-apple-darwin': { formats: ['dmg'], runtime: 'Build only; interaction unverified', blockers: ['Developer ID signing and notarization', 'macOS interaction qualification', 'Update policy'] },
  'ios-simulator': { formats: ['simulator'], runtime: 'Swift XCTest and launcher interactions on iPhone and iPad simulators', blockers: ['Operator-approved device signing and TestFlight workflow in native/IOS_RELEASE_PLAN.md', 'Physical device and TestFlight upgrade qualification', 'TestFlight/App Store upload and mobile push are separate milestones'] },
};

const extensions = { deb: 'deb', appimage: 'AppImage', nsis: 'exe', dmg: 'dmg' };

export function releaseBlockers(target) {
  if (!Object.hasOwn(targets, target)) throw new Error(`Unknown distribution target: ${target}`);
  return targets[target].blockers;
}

export function checkContainer(format, head, tail) {
  const starts = bytes => head.subarray(0, bytes.length).equals(Buffer.from(bytes));
  const valid = {
    deb: () => starts('!<arch>\n'),
    appimage: () => starts([0x7f, 0x45, 0x4c, 0x46]) && head.subarray(8, 11).equals(Buffer.from([0x41, 0x49, 2])),
    nsis: () => starts('MZ'),
    dmg: () => tail.subarray(0, 4).equals(Buffer.from('koly')),
    simulator: () => starts([0x50, 0x4b, 3, 4]),
  }[format];
  if (!valid?.()) throw new Error(`Invalid ${format} container`);
}

export async function inspectArtifact(path, format) {
  const info = await lstat(path);
  if (!info.isFile() || info.size < 512) throw new Error(`Not a nonempty regular artifact: ${path}`);
  const file = await open(path, 'r');
  const head = Buffer.alloc(16);
  const tail = Buffer.alloc(512);
  try {
    await file.read(head, 0, head.length, 0);
    await file.read(tail, 0, tail.length, info.size - tail.length);
  } finally { await file.close(); }
  checkContainer(format, head, tail);
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return { file: basename(path), bytes: info.size, sha256: hash.digest('hex'), format };
}

function command(args) {
  const result = Bun.spawnSync(args, { stdout: 'pipe', stderr: 'pipe' });
  if (result.exitCode !== 0) throw new Error(`${args[0]} artifact validation failed: ${result.stderr.toString()}`);
  return result.stdout.toString();
}

export async function validateArtifacts(target) {
  releaseBlockers(target);
  const cargo = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : resolve(root, 'src-tauri/target');
  const version = (await Bun.file(resolve(root, '../package.json')).json()).version;
  const artifacts = [];
  for (const format of targets[target].formats) {
    let pattern;
    if (format === 'simulator') {
      pattern = 'artifacts/Garcon-simulator.app.zip';
    } else {
      pattern = `${relative(root, cargo).replaceAll('\\', '/')}/${target}/release/bundle/${format}/*.${extensions[format]}`;
    }
    const files = [...new Bun.Glob(pattern).scanSync({ cwd: root, absolute: true })];
    if (files.length !== 1) throw new Error(`Expected exactly one ${format} artifact, found ${files.length}`);
    const artifact = await inspectArtifact(files[0], format);
    if (format === 'deb') {
      if (command(['dpkg-deb', '--field', files[0], 'Version']).trim() !== version
        || command(['dpkg-deb', '--field', files[0], 'Architecture']).trim() !== 'amd64') {
        throw new Error('Debian package version/architecture mismatch');
      }
      command(['dpkg-deb', '--contents', files[0]]);
    }
    if (format === 'dmg') command(['hdiutil', 'verify', files[0]]);
    if (format === 'simulator') {
      command(['unzip', '-t', files[0]]);
      const entries = command(['unzip', '-Z1', files[0]]).split('\n');
      for (const name of ['Info.plist', 'Garcon', 'bridge.js', 'PrivacyInfo.xcprivacy']) {
        if (!entries.includes('Garcon.app/' + name)) throw new Error('Simulator archive is missing ' + name);
      }
    }
    artifacts.push(artifact);
  }
  const manifest = {
    schemaVersion: 1, target, version, distribution: 'preview-only', releaseAllowed: false,
    signing: 'unsigned-not-distribution-verified',
    runtimeGate: targets[target].runtime,
    runtimeResult: 'not-attested-by-artifact-validation',
    releaseBlockers: releaseBlockers(target), artifacts,
  };
  await mkdir(resolve(root, 'artifacts'), { recursive: true });
  await Bun.write(resolve(root, `artifacts/distribution-${target}.json`), `${JSON.stringify(manifest, null, 2)}\n`);
  return manifest;
}

if (import.meta.main) {
  const [intent, target, ...extra] = process.argv.slice(2);
  if (!['preview', 'release'].includes(intent) || !target || extra.length) {
    throw new Error('Usage: bun scripts/distribution.js <preview|release> <target>');
  }
  if (intent === 'release') throw new Error(`Release blocked for ${target}:\n- ${releaseBlockers(target).join('\n- ')}`);
  console.log(JSON.stringify(await validateArtifacts(target), null, 2));
}
