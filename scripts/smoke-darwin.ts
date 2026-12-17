import assert from 'node:assert/strict';
import { mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { version } from '../package.json';
import { canaryArchive, canaryBinaryChecksum, canaryRoleBinaries } from './canary-assets.js';
import { extractCanaryRole } from './prepare-canary.ts';
import { rustBundleBinaries, sha256File } from './rust-packaging.js';
import { runSmokeCommand, smokeController, smokeExecutor } from './smoke-canary.ts';

const [directory, channel] = process.argv.slice(2);
const commit = process.env.GITHUB_SHA;
assert(commit && directory && (channel === 'stable' || channel === 'canary'));
assert.equal(process.platform, 'darwin');
assert.equal(process.arch, 'arm64');
const platform = 'darwin-arm64';
const assets = resolve(directory);
const home = await mkdtemp(join(tmpdir(), 'garcon-'));
try {
  const stable = channel === 'stable';
  const archive = (role: string) => stable
    ? `garcon${role === 'executor' ? '-executor' : ''}-v${version}-${platform}.tar.gz`
    : canaryArchive(commit, role, platform);
  const sums = (await readFile(join(assets, 'SHA256SUMS'), 'utf8')).split('\n');
  for (const role of ['controller', 'executor']) {
    const file = archive(role);
    assert(sums.includes(`${await sha256File(join(assets, file))}  ${file}`));
  }
  await writeFile(join(home, 'curl'), '#!/bin/sh\ncat "$ASSETS/${9##*/}"\n', { mode: 0o755 });
  const env = { HOME: home, PATH: `${home}:/usr/bin:/bin`, ASSETS: assets };
  for (let i = 0; i < 2; i++) runSmokeCommand(['/bin/sh', 'install.sh', channel], { env });
  const install = join(home, '.local/share/garcon/current');
  const bin = join(home, '.local/bin');
  for (const name of rustBundleBinaries) {
    const path = await realpath(join(bin, name));
    assert.equal(path, await realpath(join(install, 'bin', name)));
    runSmokeCommand(['codesign', '--verify', '--strict', path]);
  }
  const executor = join(assets, archive('executor'));
  let standalone;
  if (stable) {
    runSmokeCommand(['shasum', '-a', '256', '-c', 'SHA256SUMS'], { cwd: install });
    runSmokeCommand(['tar', '-xzf', executor, '-C', home]);
    const folder = join(home, archive('executor').slice(0, -'.tar.gz'.length));
    standalone = join(folder, `garcon-executor-${platform}`);
    runSmokeCommand(['shasum', '-a', '256', '-c', `garcon-executor-${platform}.sha256`], { cwd: folder });
  } else {
    const folder = join(home, 'executor');
    await extractCanaryRole(executor, folder, 'executor', commit, platform);
    standalone = join(folder, 'bin/garcon-executor');
    for (const [role, cwd] of [['controller', install], ['executor', folder]]) {
      runSmokeCommand(['shasum', '-a', '256', '-c', ...canaryRoleBinaries(role).map(canaryBinaryChecksum)], { cwd });
    }
    runSmokeCommand([join(folder, 'bin/garcon-cli'), '--help'], { env });
  }
  assert.equal(await sha256File(standalone), await sha256File(join(bin, 'garcon-executor')));
  runSmokeCommand([join(bin, 'garcon-cli'), '--help'], { env });
  await smokeExecutor(standalone, home);
  await smokeController(install, home, bin);
  console.log(`Verified the installed ${channel} macOS server and standalone executor`);
} finally {
  await rm(home, { recursive: true, force: true });
}
