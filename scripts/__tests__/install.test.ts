import { afterEach, beforeEach, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, readlink, realpath, rm, symlink, writeFile } from 'node:fs/promises';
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
test "$1" = -q
test "$3 $4 $5 $6 $7 $8" = '--proto =https --proto-redir =https --retry 3'
url=$9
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

async function bundle(channel: string, variant: string, commit = 'a'.repeat(40)) {
  const platform = variant === 'darwin-arm64' ? variant : `linux-x86_64-${variant}`;
  const stable = channel === 'stable';
  const tag = stable ? `v${version}` : 'canary';
  const download = join(home, 'releases/download', tag);
  const manifest = join(stable ? join(home, 'releases/latest/download') : download, 'SHA256SUMS');
  const archive = stable
    ? releaseInputs(version).find(entry => entry.kind === 'server-bundle' && entry.archive.endsWith(`-${platform}.tar.gz`))!.archive
    : canaryArchive(commit, 'controller', platform);
  const path = join(download, archive);
  const source = join(home, channel, platform);
  const folder = stable ? archive.slice(0, -'.tar.gz'.length) : '.';
  const root = join(source, folder);
  await mkdir(download, { recursive: true });
  if (stable) await mkdir(join(home, 'releases/latest/download'), { recursive: true });
  await mkdir(join(root, 'bin'), { recursive: true });
  await writeFile(join(root, 'bin/garcon-web.tar'), archive);
  const binaries = rustBundleBinaries.map(name => `bin/${name}`);
  for (const name of binaries) {
    await writeFile(join(root, name), archive, { mode: 0o755 });
  }
  const files = stable ? [folder] : [...binaries, 'bin/garcon-web.tar'];
  const tar = Bun.spawnSync(['tar', '-czf', path, '-C', source, ...files]);
  expect(tar.exitCode).toBe(0);
  const sum = `${await sha256File(path)}  ${archive}\n`;
  await writeFile(manifest, sum.replace('garcon-', 'garcon-executor-') + sum);
  return { archive, path, manifest, sum };
}

const linux = test.skipIf(process.platform !== 'linux' || process.arch !== 'x64');

linux('installs stable by default and switches the full bundle together across channels', async () => {
  const retained = new Map<string, string>();
  for (const channel of ['stable', 'canary']) {
    const { archive } = await bundle(channel, 'glibc');
    const args = channel === 'stable' ? [] : [channel];
    const result = install(args);
    expect(result.stderr.toString()).toBe('');
    expect(result.exitCode).toBe(0);
    const current = join(home, '.local/share/garcon/current');
    const commands = ['garcon-cli', 'garcon-controller', 'garcon-executor'];
    expect((await readdir(bin)).sort()).toEqual(commands);
    for (const name of commands) {
      expect(await realpath(join(bin, name))).toBe(await realpath(join(current, 'bin', name)));
      expect(await readFile(join(bin, name), 'utf8')).toBe(archive);
    }
    expect(await readFile(join(current, 'bin/garcon-web.tar'), 'utf8')).toBe(archive);
    expect(await readdir(current)).not.toContain('web');
    expect((await readdir(join(current, 'bin'))).sort()).toEqual([...commands, 'garcon-web.tar']);
    expect(await readdir(bin)).not.toContain('garcon-web.tar');
    const target = await readlink(current);
    retained.set(target, archive);
    const requests = join(home, 'requests');
    const previous = await readFile(requests, 'utf8');
    expect(install(args).exitCode).toBe(0);
    expect(await readlink(current)).toBe(target);
    expect((await readFile(requests, 'utf8')).slice(previous.length)).toMatch(/^https:\/\/[^\n]+\/SHA256SUMS\n$/);
  }
  for (const [target, archive] of retained) {
    expect(await readFile(join(target, 'bin/garcon-web.tar'), 'utf8')).toBe(archive);
  }
});

linux('rerunning --canary follows the updated manifest in the same installation', async () => {
  const current = join(home, '.local/share/garcon/current');
  const first = await bundle('canary', 'glibc');
  expect(install(['--canary']).exitCode).toBe(0);
  const previous = await readlink(current);
  const next = await bundle('canary', 'glibc', 'b'.repeat(40));
  expect(install(['--canary']).exitCode).toBe(0);
  expect(await readlink(current)).not.toBe(previous);
  expect(await readFile(join(current, 'bin/garcon-web.tar'), 'utf8')).toBe(next.archive);
  expect(await readFile(join(previous, 'bin/garcon-web.tar'), 'utf8')).toBe(first.archive);
  for (const name of rustBundleBinaries) {
    expect(await readFile(join(bin, name), 'utf8')).toBe(next.archive);
    expect(await readFile(join(previous, 'bin', name), 'utf8')).toBe(first.archive);
  }
});

linux('prints usage for both help flags without downloading', async () => {
  for (const flag of ['-h', '--help']) {
    const result = install([flag]);
    expect(result.exitCode).toBe(0);
    expect(result.stdout.toString()).toBe('Usage: sh install.sh [--canary|stable|canary] [glibc|musl] (libc on Linux only)\n');
    expect(result.stderr.toString()).toBe('');
  }
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('rejects invalid flags and extra arguments before downloading', async () => {
  for (const args of [['--unknown'], ['--canary', '--canary'], ['stable', '--canary'], ['--help', '--bad'], ['--canary', 'musl', 'extra']]) {
    const result = install(args);
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('Usage: sh install.sh [--canary|stable|canary]');
  }
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('Apple Silicon installs both channels with macOS utilities and rejects libc overrides', async () => {
  await writeFile(join(home, 'uname'), '#!/bin/sh\nif [ "$1" = -s ]; then echo Darwin; else echo arm64; fi\n', { mode: 0o755 });
  await writeFile(join(home, 'mv'), '#!/bin/sh\n[ "$1" = -hf ] || exit 1\nexec /bin/mv -Tf "$2" "$3"\n', { mode: 0o755 });
  await writeFile(join(home, 'sha256sum'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
  expect(install(['--canary', 'musl']).stderr.toString()).toContain('only supported on Linux');
  expect(install(['stable', 'glibc']).stderr.toString()).toContain('only supported on Linux');
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
  const web = join(home, '.local/share/garcon/current/bin/garcon-web.tar');
  for (const channel of ['stable', 'canary']) {
    const linuxBundle = await bundle(channel, 'glibc');
    const { manifest, sum, archive } = await bundle(channel, 'darwin-arm64');
    await writeFile(manifest, linuxBundle.sum + sum.replace('garcon-', 'garcon-executor-') + sum);
    const result = install([channel]);
    expect(result.exitCode, result.stderr.toString()).toBe(0);
    expect(await readFile(web, 'utf8')).toBe(archive);
    for (const name of rustBundleBinaries) expect(await readFile(join(bin, name), 'utf8')).toBe(archive);
    expect(await readFile(join(home, 'requests'), 'utf8')).toContain(`/download/${channel === 'stable' ? 'v' + version : channel}/${archive}`);
  }
  const active = await readFile(web, 'utf8');
  const other = await bundle('stable', 'musl');
  await writeFile(other.manifest, other.sum);
  expect(install().stderr.toString()).toContain('No macOS arm64 bundle');
  expect(await readFile(web, 'utf8')).toBe(active);
});

linux('Intel Macs fail before downloading', async () => {
  await writeFile(join(home, 'uname'), '#!/bin/sh\nif [ "$1" = -s ]; then echo Darwin; else echo x86_64; fi\n', { mode: 0o755 });
  expect(install().stderr.toString()).toContain('Apple Silicon');
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('detects musl and supports an explicit libc', async () => {
  await bundle('stable', 'musl');
  expect(install([], 'musl libc').exitCode).toBe(0);
  expect(install(['stable', 'musl']).exitCode).toBe(0);
  await bundle('canary', 'musl');
  expect(install(['canary', 'musl']).exitCode).toBe(0);
  expect(install(['--canary', 'musl']).exitCode).toBe(0);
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
  const canary = await bundle('canary', 'glibc');
  expect(install(['canary']).exitCode).toBe(0);
  await mkdir(join(old, 'web'));
  expect(install().stderr.toString()).toContain('Missing web app');
  await rm(join(old, 'web'), { recursive: true });
  await writeFile(join(old, 'bin/garcon-web.tar'), '');
  expect(install().stderr.toString()).toContain('Missing web app');
  await rm(join(old, 'bin/garcon-web.tar'));
  expect(install().stderr.toString()).toContain('Missing web app');
  await rm(join(old, 'bin/garcon-cli'));
  expect(install().stderr.toString()).toContain('Missing executable bin/garcon-cli');
  expect(await readFile(join(current, 'bin/garcon-web.tar'), 'utf8')).toBe(canary.archive);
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
  await symlink('elsewhere', join(bin, 'garcon-controller'));
  expect(install().stderr.toString()).toContain('garcon-controller');
  expect(await readlink(join(bin, 'garcon-controller'))).toBe('elsewhere');
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('preserves unmanaged paths at the activation point', async () => {
  const root = join(home, '.local/share/garcon');
  const current = join(root, 'current');
  await mkdir(root, { recursive: true });
  await symlink('elsewhere', current);
  expect(install().stderr.toString()).toContain(current);
  expect(await readlink(current)).toBe('elsewhere');
  await rm(current);
  await writeFile(current, 'existing');
  expect(install().stderr.toString()).toContain(current);
  expect(await readFile(current, 'utf8')).toBe('existing');
  await rm(current);
  await mkdir(current);
  expect(install().stderr.toString()).toContain(current);
  expect(await readdir(current)).toEqual([]);
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});
