import { chmod, copyFile, cp, lstat, mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { canaryArchives, canaryChecksums, canaryRoleFiles, canaryRoles, checksumName, verifyCanaryAssets } from './canary-assets.js';
import { bundleFiles } from './release-assets.js';
import { rustBundleBinaries, sha256File } from './rust-packaging.js';
import { runSmokeCommand, smokeCanaryRole } from './smoke-canary.js';

const root = resolve(import.meta.dir, '..');

async function prepareCanary(bundle: string, musl: string, output: string, commit: string) {
  const archives = canaryArchives(commit);
  const inputs = await bundleFiles(bundle);
  if (JSON.stringify((await readdir(musl)).sort()) !== JSON.stringify([...rustBundleBinaries].sort())) {
    throw new Error('Expected the four Linux x86-64 musl binaries');
  }
  await mkdir(output, { recursive: true });
  if ((await readdir(output)).length !== 0) throw new Error('Expected an empty canary output directory');

  const scratch = await mkdtemp(join(tmpdir(), 'garcon-canary-'));
  try {
    for (const [index, role] of canaryRoles.entries()) {
      const stage = join(scratch, `${role}-stage`);
      const extracted = join(scratch, `${role}-extracted`);
      await mkdir(join(stage, 'bin'), { recursive: true });
      const names = [`garcon-${role}`, 'garcon-cli'];
      for (const name of names) {
        const source = join(musl, name);
        const info = await lstat(source);
        if (!info.isFile() || info.size === 0) throw new Error(`Invalid musl binary: ${source}`);
        const binary = join(stage, 'bin', name);
        await copyFile(source, binary);
        await chmod(binary, 0o755);
      }
      await copyFile(join(root, 'LICENSE'), join(stage, 'LICENSE'));
      await writeFile(join(stage, 'canary-manifest.json'), `${JSON.stringify({ commit, role,
        target: 'x86_64-unknown-linux-musl', linkage: 'static', binaries: names.map(name => `bin/${name}`) }, null, 2)}\n`);
      if (role === 'executor') {
        const binary = 'bin/garcon-executor';
        await writeFile(join(stage, 'garcon-executor.sha256'), `${await sha256File(join(stage, binary))}  ${binary}\n`);
      } else {
        await mkdir(join(stage, 'web'));
        await cp(join(bundle, 'web/build'), join(stage, 'web/build'), { recursive: true });
      }
      const archive = join(output, archives[index]);
      runSmokeCommand(['tar', '--sort=name', '--owner=0', '--group=0', '--numeric-owner', '-czf', archive, '-C', stage,
        ...canaryRoleFiles(role, inputs)]);
      await mkdir(extracted);
      runSmokeCommand(['tar', '-xzf', archive, '-C', extracted]);
      await smokeCanaryRole(role, extracted, scratch);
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
  const [bundle, musl, output, ...extra] = process.argv.slice(2);
  const commit = process.env.GITHUB_SHA;
  if (!bundle || !musl || !output || extra.length || !commit) {
    throw new Error('Usage: GITHUB_SHA=<commit> bun scripts/prepare-canary.ts <bundle> <musl> <output>');
  }
  await prepareCanary(resolve(bundle), resolve(musl), resolve(output), commit);
}
