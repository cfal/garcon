import { afterEach, beforeEach, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, readlink, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { version as canaryVersion } from '../../package.json';
import { canaryArchive } from '../canary-assets.js';
import { releaseInputs } from '../release-assets.js';
import { rustBundleBinaries, sha256File } from '../rust-packaging.js';

const installer = join(import.meta.dir, '../../install.sh');
const version = '1.2.3';
let home: string;
let bin: string;
let root: string;

beforeEach(async () => {
  home = await mkdtemp(join(tmpdir(), 'garcon install-'));
  bin = join(home, '.local/bin');
  root = join(home, '.local/share/garcon');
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

async function mockAppleSilicon() {
  await writeFile(join(home, 'uname'), '#!/bin/sh\nif [ "$1" = -s ]; then echo Darwin; else echo arm64; fi\n', { mode: 0o755 });
  await writeFile(join(home, 'mv'), '#!/bin/sh\n[ "$1" = -hf ] || exit 1\nexec /bin/mv -Tf "$2" "$3"\n', { mode: 0o755 });
  await writeFile(join(home, 'sha256sum'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
  await writeFile(join(home, 'df'), `#!/bin/sh
[ "$1" = -lP ] || exit 1
echo 'Filesystem 512-blocks Used Available Capacity Mounted on'
if [ -f "$HOME/remote" ]; then exit 0; fi
echo '/dev/disk1s1 100 30 70 30% /'
if [ -f "$HOME/warn" ]; then echo warning >&2; fi
`, { mode: 0o755 });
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
  const identity = stable ? { version, kind: 'server-bundle' } : { version: canaryVersion, commit, role: 'controller' };
  const metadata = stable ? 'bundle-manifest.json' : 'canary-manifest.json';
  await writeFile(join(root, metadata), JSON.stringify(identity, null, 2));
  await writeFile(join(root, 'LICENSE'), 'license');
  const checksums = stable ? ['SHA256SUMS'] : rustBundleBinaries.map(name => name + '.sha256');
  for (const file of checksums) await writeFile(join(root, file), 'checksum');
  const files = stable ? [folder] : [...binaries, 'bin/garcon-web.tar', 'LICENSE', metadata, ...checksums];
  const tar = Bun.spawnSync(['tar', '-czf', path, '-C', source, ...files]);
  expect(tar.exitCode).toBe(0);
  const sum = `${await sha256File(path)}  ${archive}\n`;
  await writeFile(manifest, sum.replace('garcon-', 'garcon-executor-') + sum);
  return { archive, path, manifest, sum };
}

const linuxX64 = process.platform === 'linux' && process.arch === 'x64';
const appleSilicon = process.platform === 'darwin' && process.arch === 'arm64';
const linux = test.skipIf(!linuxX64);
const supported = test.skipIf(!linuxX64 && !appleSilicon);

async function activate(channel: 'stable' | 'canary', revision = 'a', variant = appleSilicon ? 'darwin-arm64' : 'glibc') {
  await bundle(channel, variant, revision.repeat(40));
  const result = install([channel]);
  expect(result.exitCode, result.stderr.toString()).toBe(0);
  return basename(await readlink(join(root, 'current')));
}

async function installed() {
  return (await readdir(join(root, 'versions'))).sort();
}

supported('keeps the last two distinct selections across channels, including a return to a cached build', async () => {
  const stable = await activate('stable');
  const first = await activate('canary');
  expect(install().exitCode).toBe(0);
  const second = await activate('canary', 'b');
  expect(await installed()).toEqual([stable, second].sort());
  expect(await installed()).not.toContain(first);
  expect(install(['--canary']).exitCode).toBe(0);
  expect(await installed()).toEqual([stable, second].sort());
  const third = await activate('canary', 'c');
  expect(await installed()).toEqual([second, third].sort());
  expect((await readdir(root)).sort()).toEqual(['current', 'versions']);
});

supported('leaves cached bundles alone when there is no current selection', async () => {
  const first = await activate('stable');
  const second = await activate('canary');
  await rm(join(root, 'current'));
  await bundle('canary', appleSilicon ? 'darwin-arm64' : 'glibc', 'b'.repeat(40));
  const result = install(['canary']);
  expect(result.exitCode).toBe(0);
  expect(result.stderr.toString()).toBe('');
  const third = basename(await readlink(join(root, 'current')));
  expect(await installed()).toEqual([first, second, third].sort());
});

supported('keeps a running bundle until the first switch after it exits', async () => {
  const running = await activate('stable');
  const program = join(root, 'versions', running, 'bin/garcon-executor');
  const source = join(import.meta.dir, 'fixtures/idle-executor.c');
  const build = Bun.spawnSync(['cc', source, '-o', program]);
  expect(build.exitCode, build.stderr.toString()).toBe(0);
  const child = Bun.spawn([program], { stdin: 'pipe', stdout: 'pipe' });
  try {
    expect(await new Response(child.stdout).text()).toBe('ready\n');
    await activate('canary');
    await activate('canary', 'b');
    expect(await installed()).toHaveLength(3);
    expect(await installed()).toContain(running);
    if (linuxX64) {
      await writeFile(join(home, 'readlink'), `#!/bin/sh
if [ "$1" = "/proc/${child.pid}/exe" ]; then exit 1; fi
exec /usr/bin/readlink "$@"
`, { mode: 0o755 });
      await bundle('canary', 'glibc', 'c'.repeat(40));
      const uncertain = install(['canary']);
      expect(uncertain.exitCode).toBe(0);
      expect(uncertain.stderr.toString()).toContain('Could not safely clean up');
      expect(await installed()).toContain(running);
    }
  } finally {
    await child.stdin.end();
    await child.exited;
  }
  expect(child.exitCode).toBe(0);
  const before = await installed();
  expect(install(['canary']).exitCode).toBe(0);
  expect(await installed()).toEqual(before);
  const previous = basename(await readlink(join(root, 'current')));
  const current = await activate('canary', 'd');
  expect(await installed()).toEqual([previous, current].sort());
});

supported('leaves unrelated, symlinked and unrecognized directories alone', async () => {
  const first = await activate('stable');
  const versions = join(root, 'versions');
  const directory = join(versions, first);
  await writeFile(join(directory, '.private'), 'keep');
  const alias = first.replace(/[0-9a-f]{64}$/, 'f'.repeat(64));
  await symlink(directory, join(versions, alias));
  await mkdir(join(versions, 'garcon-custom'));
  const second = await activate('canary');
  await writeFile(join(versions, second, 'canary-manifest.json'), '{}');
  const third = await activate('canary', 'b');
  await rm(join(versions, third, 'bin/garcon-cli'));
  await symlink(join(directory, 'bin/garcon-cli'), join(versions, third, 'bin/garcon-cli'));
  await activate('canary', 'e');
  const fourth = await activate('canary', 'c');
  const fifth = await activate('canary', 'd');
  expect(await installed()).toEqual([first, alias, 'garcon-custom', second, third, fourth, fifth].sort());
  expect(await readFile(join(directory, '.private'), 'utf8')).toBe('keep');
});

linux('prunes on local BusyBox filesystems without relying on df -l or find -delete', async () => {
  await writeFile(join(home, 'df'), `#!/bin/sh
[ "$1" = -PT ] || exit 1
echo "Filesystem Type 1024-blocks Used Available Capacity Mounted on"
echo "/dev/root $(cat "$HOME/fstype") 100 30 70 30% /"
`, { mode: 0o755 });
  await writeFile(join(home, 'find'), `#!/bin/sh
for arg do [ "$arg" != -delete ] || exit 1; done
exec /usr/bin/find "$@"
`, { mode: 0o755 });
  const type = join(home, 'fstype');
  await writeFile(type, 'nfs4');
  const first = await activate('canary');
  const second = await activate('canary', 'b');
  expect(install(['canary']).stderr.toString()).toBe('');
  const third = await activate('canary', 'c');
  expect(await installed()).toEqual([first, second, third].sort());
  await writeFile(type, 'ext4');
  const fourth = await activate('canary', 'd');
  expect(await installed()).toEqual([third, fourth].sort());
});

linux('checks bundle names and archive checksums with ASCII ranges', async () => {
  await writeFile(join(home, 'grep'), `#!/bin/sh
if [ "$LC_ALL" != C ]; then exit 1; fi
exec /usr/bin/grep "$@"
`, { mode: 0o755 });
  await activate('stable');
  const previous = await activate('canary');
  const current = await activate('canary', 'b');
  expect(await installed()).toEqual([previous, current].sort());
});

linux('defers cleanup when procfs hides processes or mount information is unavailable', async () => {
  const mounts = join(home, 'mountinfo');
  await writeFile(mounts, '1 2 0:1 / /proc rw - proc proc rw,hidepid=2\n');
  await writeFile(join(home, 'awk'), `#!/bin/sh
for arg do
  shift
  if [ "$arg" = /proc/self/mountinfo ]; then arg="$HOME/mountinfo"; fi
  set -- "$@" "$arg"
done
exec /usr/bin/awk "$@"
`, { mode: 0o755 });
  const first = await activate('stable');
  const second = await activate('canary');
  const third = await activate('canary', 'b');
  expect(await installed()).toEqual([first, second, third].sort());
  await rm(mounts);
  const missing = install();
  expect(missing.exitCode).toBe(0);
  expect(missing.stderr.toString()).toBe('Garcon: Could not safely clean up older bundles.\n');
  expect(await installed()).toEqual([first, second, third].sort());
  await writeFile(mounts, `1 2 0:1 / /versions/${second}/bin rw - ext4 /dev/root rw\n`);
  expect(install(['canary']).exitCode).toBe(0);
  expect(await installed()).toEqual([first, second, third].sort());
  await rm(join(home, 'awk'));
  const fourth = await activate('canary', 'c');
  expect(await installed()).toEqual([third, fourth].sort());
});

supported('skips pruning on non-local storage and never prunes on failed activation', async () => {
  const first = await activate('stable');
  const second = await activate('canary');
  await writeFile(join(home, 'df'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
  const third = await activate('canary', 'b');
  expect(await installed()).toEqual([first, second, third].sort());
  await rm(join(home, 'df'));
  await writeFile(join(home, 'mv'), `#!/bin/sh
case "$3" in */current) exit 1 ;; esac
exec /bin/mv "$@"
`, { mode: 0o755 });
  expect(install().exitCode).not.toBe(0);
  expect(basename(await readlink(join(root, 'current')))).toBe(third);
  expect(await installed()).toEqual([first, second, third].sort());
  await rm(join(home, 'mv'));
  expect(install(['canary']).exitCode).toBe(0);
  expect(await installed()).toEqual([first, second, third].sort());
  expect(install().exitCode).toBe(0);
  expect(await installed()).toEqual([first, third].sort());
});

linux('refuses a competing installer without releasing its lock', async () => {
  await mkdir(join(root, '.install.lock'), { recursive: true });
  await bundle('stable', 'glibc');
  const result = install();
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('.install.lock');
  expect(await readdir(join(root, '.install.lock'))).toEqual([]);
  expect(await Bun.file(join(home, 'requests')).exists()).toBe(false);
});

linux('releases the lock even if removing the staging directory fails', async () => {
  await bundle('stable', 'glibc');
  await writeFile(join(home, 'rm'), '#!/bin/sh\nexit 1\n', { mode: 0o755 });
  expect(install().exitCode).toBe(0);
  expect(await readdir(root)).not.toContain('.install.lock');
  await rm(join(home, 'rm'));
  expect(install().exitCode).toBe(0);
});

linux('macOS skips uncertain scans and restores a bundle opened during cleanup', async () => {
  await mockAppleSilicon();
  const first = await activate('canary', 'a', 'darwin-arm64');
  const stable = await activate('stable', 'a', 'darwin-arm64');
  const lsof = join(home, 'lsof');
  await writeFile(lsof, '#!/bin/sh\nexit 1\n', { mode: 0o755 });
  const canary = await activate('canary', 'b', 'darwin-arm64');
  const all = [first, stable, canary].sort();
  expect(await installed()).toEqual(all);
  async function switchChannel() {
    const current = basename(await readlink(join(root, 'current')));
    const result = install([current === canary ? 'stable' : 'canary']);
    expect(result.exitCode).toBe(0);
    expect(basename(await readlink(join(root, 'current')))).toBe(current === canary ? stable : canary);
    return result.stderr.toString();
  }
  const scan = `#!/bin/sh
root="$HOME/.local/share/garcon"
echo "n$(readlink "$root/current")/bin/garcon-web.tar"
`;
  await writeFile(lsof, scan + 'echo "incomplete listing" >&2\n');
  expect(await switchChannel()).toContain('Could not safely clean up');
  expect(await installed()).toEqual(all);
  await writeFile(lsof, scan);
  for (const mode of ['remote', 'warn']) {
    await writeFile(join(home, mode), '');
    expect(await switchChannel()).toContain('Could not safely clean up');
    expect(await installed()).toEqual(all);
    await rm(join(home, mode));
  }
  await writeFile(join(home, 'ps'), `#!/bin/sh
if [ "$2" = 'uid=,ucomm=' ]; then echo '99999 garcon-controlle'; else echo '99999 (garcon-controlle)'; fi
`, { mode: 0o755 });
  expect(await switchChannel()).toContain('Could not safely clean up');
  expect(await installed()).toEqual(all);
  await rm(join(home, 'ps'));
  await writeFile(lsof, scan + `for retired in "$root"/versions/.retiring.*; do
  if [ -d "$retired/bundle" ]; then echo "n$retired/bundle/bin/garcon-controller"; fi
done
`);
  expect(await switchChannel()).toContain('Could not safely clean up');
  expect(await installed()).toEqual(all);
  await writeFile(lsof, scan + `echo "n$root/versions/${first}"\n`);
  expect(await switchChannel()).toBe('');
  expect(await installed()).toEqual(all);
  await writeFile(lsof, scan);
  expect(await switchChannel()).toBe('');
  expect(await installed()).toEqual([stable, canary].sort());
});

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
  await mockAppleSilicon();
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
