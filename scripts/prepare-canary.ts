import assert from 'node:assert/strict';
import { chmod, copyFile, lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { version } from '../package.json';
import { canaryArchive, canaryArchives, canaryBinaryChecksum, canaryChecksums, canaryRoleBinaries, canaryRoleFiles, canaryRoles, checksumName, verifyCanaryAssets } from './canary-assets.js';
import { bundleFiles } from './release-assets.js';
import { serverPlatforms, sha256File } from './rust-packaging.js';
import { runSmokeCommand, smokeCanaryRole } from './smoke-canary.js';

const root = resolve(import.meta.dir, '..');
const license = join(root, 'LICENSE');
const manifestName = 'canary-manifest.json';

function roleManifest(role: string, commit: string, platform: string) {
  const spec = serverPlatforms.find(({ suffix }) => suffix === platform);
  if (!spec) throw new Error(`Unknown canary platform: ${platform}`);
  return { version, commit, role, target: spec.target, linkage: spec.libc ? 'static' : 'dynamic', binaries: canaryRoleBinaries(role) };
}

export async function extractCanaryRole(archive: string, extracted: string, role: string, commit: string, platform: string) {
  const expected = canaryRoleFiles(role);
  await mkdir(extracted);
  runSmokeCommand(['tar', '-xzf', archive, '-C', extracted]);
  const actual: string[] = [];
  for (const entry of await readdir(extracted, { recursive: true, withFileTypes: true })) {
    const path = relative(extracted, join(entry.parentPath, entry.name));
    if (entry.isDirectory() && expected.some(file => file.startsWith(`${path}/`))) continue;
    if (!entry.isFile() || (await lstat(join(extracted, path))).size === 0) {
      throw new Error(`Invalid extracted ${role} entry: ${path}`);
    }
    actual.push(path);
  }
  assert.deepEqual(actual.sort(), expected, `Extracted ${role} archive inventory differs`);
  assert.deepEqual(JSON.parse(await readFile(join(extracted, manifestName), 'utf8')), roleManifest(role, commit, platform),
    `Invalid ${role} canary manifest`);
  assert.ok((await readFile(join(extracted, 'LICENSE'))).equals(await readFile(license)), `Invalid ${role} LICENSE`);
}

export async function packageCanaryRole({ role, commit, bundle, platform, archive, scratch }: {
  role: string; commit: string; bundle: string; platform: string; archive: string; scratch: string;
}) {
  const stage = join(scratch, `${platform}-${role}-stage`);
  const extracted = join(scratch, `${platform}-${role}-extracted`);
  await mkdir(join(stage, 'bin'), { recursive: true });
  const manifest = roleManifest(role, commit, platform);
  for (const path of manifest.binaries) {
    const source = join(bundle, path);
    const info = await lstat(source);
    if (!info.isFile() || info.size === 0) throw new Error(`Invalid ${platform} binary: ${source}`);
    const binary = join(stage, path);
    await copyFile(source, binary);
    await chmod(binary, 0o755);
    await writeFile(join(stage, canaryBinaryChecksum(path)), `${await sha256File(binary)}  ${path}\n`);
  }
  await copyFile(license, join(stage, 'LICENSE'));
  await writeFile(join(stage, manifestName), `${JSON.stringify(manifest, null, 2)}\n`);
  if (role === 'controller') {
    const archivePath = 'bin/garcon-web.tar';
    await copyFile(join(bundle, archivePath), join(stage, archivePath));
    await chmod(join(stage, archivePath), 0o644);
  }
  runSmokeCommand(['tar', '--sort=name', '--owner=0', '--group=0', '--numeric-owner', '-czf', archive, '-C', stage,
    ...canaryRoleFiles(role)]);
  await extractCanaryRole(archive, extracted, role, commit, platform);
  return extracted;
}

async function prepareCanary(input: string, output: string, commit: string) {
  const archives = canaryArchives(commit);
  if (runSmokeCommand(['git', 'rev-parse', 'HEAD'], { cwd: root }).trim() !== commit) {
    throw new Error('Checkout does not match the canary build');
  }
  await mkdir(output, { recursive: true });
  if ((await readdir(output)).length !== 0) throw new Error('Expected an empty canary output directory');

  const scratch = await mkdtemp(join(tmpdir(), 'garcon-canary-'));
  try {
    for (const { suffix: platform, libc } of serverPlatforms) {
      const bundle = join(input, platform);
      await bundleFiles(bundle);
      for (const role of canaryRoles) {
        const archive = join(output, canaryArchive(commit, role, platform));
        const extracted = await packageCanaryRole({ role, commit, bundle, platform, archive, scratch });
        if (libc) await smokeCanaryRole(role, extracted, scratch);
      }
    }
    const checksums = await canaryChecksums(output, archives);
    await writeFile(join(output, checksumName), checksums);
    await verifyCanaryAssets(output, archives);
    console.log(checksums.trimEnd());
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const [input, output, ...extra] = process.argv.slice(2);
  const commit = process.env.GITHUB_SHA;
  if (!input || !output || extra.length || !commit) {
    throw new Error('Usage: GITHUB_SHA=<commit> bun scripts/prepare-canary.ts <input> <output>');
  }
  await prepareCanary(resolve(input), resolve(output), commit);
}
