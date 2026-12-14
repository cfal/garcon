import { afterEach, beforeEach, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, readlink, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { canaryArchive } from '../canary-assets.js';
import { releaseInputs } from '../release-assets.js';
import { rustBundleBinaries, sha256File } from '../rust-packaging.js';

const installer = join(import.meta.dir, '../../install.sh');
const version = '1.2.3';
let home: string;
let bin: string;

beforeEach(async () => {
  home = await mkdtemp(join(tmpdir(), 'garcon-install-'));
  bin = join(home, '.local/bin');
  await mkdir(bin, { recursive: true });
  await writeFile(join(home, 'curl'), `#!/bin/sh
set -eu
for url do :; done
echo "$url" >> requests
cat "$HOME/releases/\${url#https://github.com/cfal/garcon/releases/}"
`, { mode: 0o755 });
  await writeFile(join(home, 'ldd'), '#!/bin/sh\necho "$LIBC" >&2\n', { mode: 0o755 });
});

afterEach(() => rm(home, { recursive: true, force: true }));

function install(args: string[] = [], libc = 'glibc') {
  return Bun.spawnSync(['sh', '-s', '--', ...args], {
    cwd: home, stdin: Bun.file(installer),
    env: { HOME: home, PATH: `${home}:/usr/bin:/bin`, LIBC: libc },
  });
}

async function bundle(channel: string, libc: string) {
  const stable = channel === 'stable';
  const tag = stable ? `v${version}` : channel === 'main' ? 'main-build' : 'canary';
  const download = join(home, 'releases/download', tag);
  const manifest = join(stable ? join(home, 'releases/latest/download') : download, 'SHA256SUMS');
  const archive = stable
    ? releaseInputs(version).find(entry => entry.kind === 'server-bundle' && 'libc' in entry && entry.libc === libc)!.archive
    : canaryArchive('a'.repeat(40), 'controller', libc);
  const path = join(download, archive);
  const source = join(home, channel, libc);
  const folder = stable ? archive.slice(0, -'.tar.gz'.length) : '.';
  const root = join(source, folder);
  await mkdir(download, { recursive: true });
  if (stable) await mkdir(join(home, 'releases/latest/download'), { recursive: true });
  await mkdir(join(root, 'bin/garcon-cli-only'), { recursive: true });
  await mkdir(join(root, 'web/build'), { recursive: true });
  await writeFile(join(root, 'web/build/index.html'), channel);
  for (const name of [...rustBundleBinaries, 'garcon-cli-only/garcon-cli']) {
    await writeFile(join(root, 'bin', name), archive, { mode: 0o755 });
  }
  const tar = Bun.spawnSync(['tar', '-czf', path, '-C', source, folder]);
  expect(tar.exitCode).toBe(0);
  const sum = `${await sha256File(path)}  ${archive}\n`;
  await writeFile(manifest, sum.replace('garcon-', 'garcon-executor-') + sum);
  return { archive, path, manifest, sum };
}

const linux = test.skipIf(process.platform !== 'linux' || process.arch !== 'x64');

linux('installs stable by default and switches the full bundle together across channels', async () => {
  for (const channel of ['stable', 'canary', 'main']) {
    const { archive } = await bundle(channel, 'glibc');
    const args = channel === 'stable' ? [] : [channel];
    const result = install(args);
    expect(result.stderr.toString()).toBe('');
    expect(result.exitCode).toBe(0);
    const current = join(home, '.local/share/garcon/current');
    for (const name of rustBundleBinaries) {
      expect(await realpath(join(bin, name))).toBe(await realpath(join(current, 'bin', name)));
      expect(await readFile(join(bin, name), 'utf8')).toBe(archive);
    }
    expect(await readFile(join(current, 'web/build/index.html'), 'utf8')).toBe(channel);
    const target = await readlink(current);
    expect(install(args).exitCode).toBe(0);
    expect(await readlink(current)).toBe(target);
  }
});

linux('detects musl and supports an explicit libc', async () => {
  await bundle('stable', 'musl');
  expect(install([], 'musl libc').exitCode).toBe(0);
  expect(install(['stable', 'musl']).exitCode).toBe(0);
  expect(install(['stable', 'unknown']).exitCode).not.toBe(0);
  expect(install(['unknown']).exitCode).not.toBe(0);
});

linux('failed downloads, ambiguous checksums and damaged archives preserve the active install', async () => {
  const stable = await bundle('stable', 'glibc');
  expect(install().exitCode).toBe(0);
  expect(install(['canary']).exitCode).not.toBe(0);
  const canary = await bundle('canary', 'glibc');
  await writeFile(canary.manifest, canary.sum.repeat(2));
  expect(install(['canary']).exitCode).not.toBe(0);
  await writeFile(canary.manifest, canary.sum);
  await writeFile(canary.path, 'truncated');
  expect(install(['canary']).stderr.toString()).toContain('Checksum mismatch');
  expect((await readdir(join(home, '.local/share/garcon'))).sort()).toEqual(['current', 'versions']);
  expect(await readFile(join(bin, 'garcon-controller'), 'utf8')).toBe(stable.archive);
});

linux('rejects the old stable format and incomplete cached bundles', async () => {
  const stable = await bundle('stable', 'glibc');
  await writeFile(stable.manifest, `${'0'.repeat(64)}  garcon-v0.4.2-linux-x64.zip\n`);
  expect(install().stderr.toString()).toContain('No Linux x86-64 glibc bundle');
  await writeFile(stable.manifest, stable.sum);
  expect(install().exitCode).toBe(0);
  const current = join(home, '.local/share/garcon/current');
  const old = await realpath(current);
  await bundle('main', 'glibc');
  expect(install(['main']).exitCode).toBe(0);
  await rm(join(old, 'web/build/index.html'));
  expect(install().stderr.toString()).toContain('Missing web app');
  expect(await readFile(join(current, 'web/build/index.html'), 'utf8')).toBe('main');
});

linux('rejects unsupported architectures before downloading', async () => {
  await writeFile(join(home, 'uname'), '#!/bin/sh\nif [ "$1" = -s ]; then echo Linux; else echo aarch64; fi\n', { mode: 0o755 });
  expect(install().stderr.toString()).toContain('Linux x86-64');
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('refuses to overwrite commands outside the installation', async () => {
  await writeFile(join(bin, 'garcon-cli'), 'existing');
  expect(install().stderr.toString()).toContain('garcon-cli');
  expect(await readFile(join(bin, 'garcon-cli'), 'utf8')).toBe('existing');
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});
