import assert from 'node:assert/strict';
import { chmod, copyFile, cp, lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, relative, resolve } from 'node:path';
import { canaryArchive, canaryArchives, canaryChecksums, canaryRoleBinaries, canaryRoleFiles, canaryRoles, checksumName, verifyCanaryAssets } from './canary-assets.js';
import { bundleFiles } from './release-assets.js';
import { linuxLibcs, sha256File } from './rust-packaging.js';
import { runSmokeCommand, smokeCanaryRole } from './smoke-canary.js';

const root = resolve(import.meta.dir, '..');
const license = join(root, 'LICENSE');
const manifestName = 'canary-manifest.json';

function roleManifest(role: string, commit: string, libc: string) {
  const target = libc === 'glibc' ? 'x86_64-unknown-linux-gnu' : 'x86_64-unknown-linux-musl';
  return { commit, role, target, linkage: 'static', binaries: canaryRoleBinaries(role) };
}

export async function extractCanaryRole(archive: string, extracted: string, role: string, inputs: string[], commit: string, libc: string) {
  const expected = canaryRoleFiles(role, inputs);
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
  assert.deepEqual(JSON.parse(await readFile(join(extracted, manifestName), 'utf8')), roleManifest(role, commit, libc),
    `Invalid ${role} canary manifest`);
  assert.ok((await readFile(join(extracted, 'LICENSE'))).equals(await readFile(license)), `Invalid ${role} LICENSE`);
}

export async function packageCanaryRole({ role, commit, bundle, libc, inputs, archive, scratch }: {
  role: string; commit: string; bundle: string; libc: string; inputs: string[]; archive: string; scratch: string;
}) {
  const stage = join(scratch, `${libc}-${role}-stage`);
  const extracted = join(scratch, `${libc}-${role}-extracted`);
  await mkdir(join(stage, 'bin/garcon-cli-only'), { recursive: true });
  const manifest = roleManifest(role, commit, libc);
  for (const path of manifest.binaries) {
    const source = join(bundle, 'bin', basename(path));
    const info = await lstat(source);
    if (!info.isFile() || info.size === 0) throw new Error(`Invalid ${libc} binary: ${source}`);
    const binary = join(stage, path);
    await copyFile(source, binary);
    await chmod(binary, 0o755);
  }
  await copyFile(license, join(stage, 'LICENSE'));
  await writeFile(join(stage, manifestName), `${JSON.stringify(manifest, null, 2)}\n`);
  if (role === 'executor') {
    const binary = 'bin/garcon-executor';
    await writeFile(join(stage, 'garcon-executor.sha256'), `${await sha256File(join(stage, binary))}  ${binary}\n`);
  } else {
    await mkdir(join(stage, 'web'));
    await cp(join(bundle, 'web/build'), join(stage, 'web/build'), { recursive: true });
  }
  runSmokeCommand(['tar', '--sort=name', '--owner=0', '--group=0', '--numeric-owner', '-czf', archive, '-C', stage,
    ...canaryRoleFiles(role, inputs)]);
  await extractCanaryRole(archive, extracted, role, inputs, commit, libc);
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
    for (const libc of linuxLibcs) {
      const bundle = join(input, libc);
      const inputs = await bundleFiles(bundle);
      for (const role of canaryRoles) {
        const archive = join(output, canaryArchive(commit, role, libc));
        const extracted = await packageCanaryRole({ role, commit, bundle, libc, inputs, archive, scratch });
        await smokeCanaryRole(role, extracted, scratch);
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
