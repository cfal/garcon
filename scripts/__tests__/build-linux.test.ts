import { expect, test } from 'bun:test';
import { lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bundleFiles, staticExecutorFiles } from '../release-assets.js';
import { smokeWebArchive } from '../smoke-web-archive.js';

const script = join(import.meta.dir, '..', 'build-linux.sh');

test.skipIf(process.platform !== 'linux')('Linux packaging builds each libc once and rejects dynamic binaries before staging', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-linux-'));
  try {
    const web = join(cwd, 'web/build');
    const bundle = join(cwd, 'dist/rust');
    const executor = join(cwd, 'dist/rust-static-executor');
    await mkdir(web, { recursive: true });
    await writeFile(join(web, 'index.html'), 'synthetic web');
    await writeFile(join(web, '.garcon-build-input-hash'), 'checkout only');
    await writeFile(join(cwd, 'cargo'), `#!/bin/sh
set -eu
echo "$*" >> builds
if [ "$6" != aarch64-unknown-linux-musl ]; then
  test "$CFLAGS_aarch64_unknown_linux_musl" = -g0
fi
case "$6" in
  x86_64-unknown-linux-gnu) test "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS" = '-C target-feature=+crt-static --cfg getrandom_backend="linux_getrandom"' ;;
  x86_64-unknown-linux-musl)
    test "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER" = musl-gcc
    test "$CC_x86_64_unknown_linux_musl" = musl-gcc
    ;;
  aarch64-unknown-linux-musl)
    test "$CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER" = musl-gcc
    test "$CC_aarch64_unknown_linux_musl" = musl-gcc
    test "$CFLAGS_aarch64_unknown_linux_musl" = '-g0 -mno-outline-atomics'
    test -s atomic-probe
    test "$#" = 8
    test "$8" = garcon-executor
    ;;
  *) exit 1 ;;
esac
bin="$CARGO_TARGET_DIR/$6/dist"
mkdir -p "$bin"
shift 6
while [ "$#" -gt 0 ]; do
  test "$1" = --bin
  echo "$bin/$2" > "$bin/$2"
  shift 2
done
`, { mode: 0o755 });
    await writeFile(join(cwd, 'readelf'), `#!/bin/sh
test -s "$3" || exit 1
if [ "$3" = "$DYNAMIC" ]; then echo " (NEEDED)"; fi
`, { mode: 0o755 });
    const run = (args: string[], dynamic = '') => Bun.spawnSync(['bash', script, ...args], {
      cwd, env: { ...process.env, PATH: `${cwd}:${process.env.PATH}`, CARGO_TARGET_DIR: 'out', CFLAGS_aarch64_unknown_linux_musl: '-g0', DYNAMIC: dynamic },
    });
    const archive = join(cwd, 'garcon-web.tar');
    expect(run([]).exitCode).not.toBe(0);
    await writeFile(archive, '');
    expect(run([]).exitCode).not.toBe(0);
    await writeFile(archive, 'synthetic archive');
    for (const libc of ['glibc', 'musl']) {
      const result = run(libc === 'glibc' ? [] : [libc]);
      expect(result.stderr.toString()).toBe('');
      expect(result.exitCode).toBe(0);
      const files: string[] = await bundleFiles(bundle);
      expect(files.filter(file => file.endsWith('.tar'))).toEqual(['bin/garcon-web.tar']);
      expect(await readdir(bundle)).not.toContain('web');
      expect((await lstat(join(bundle, 'bin/garcon-web.tar'))).mode & 0o777).toBe(0o644);
      expect(await readFile(join(bundle, 'bin/garcon-web.tar'))).toEqual(await readFile(archive));
      const standalone = await staticExecutorFiles(executor, libc);
      const binary = `garcon-executor-linux-x86_64-${libc}`;
      expect(standalone.sort()).toEqual([binary, `${binary}.sha256`]);
      expect(await readFile(join(executor, binary))).toEqual(await readFile(join(bundle, 'bin/garcon-executor')));
    }
    const builds = await readFile(join(cwd, 'builds'), 'utf8');
    expect(builds.trim().split('\n')).toEqual(['gnu', 'musl'].map(target =>
      `build --locked --profile dist --target x86_64-unknown-linux-${target} --bin garcon-executor --bin garcon-controller --bin garcon-cli`));
    const dynamicExecutor = run(['glibc', '--executor-only'], 'out/x86_64-unknown-linux-gnu/dist/garcon-executor');
    expect(dynamicExecutor.exitCode).not.toBe(0);
    expect(dynamicExecutor.stderr.toString()).toContain('garcon-executor has an ELF interpreter');
    const bad = run([], 'out/x86_64-unknown-linux-gnu/dist/garcon-cli');
    expect(bad.exitCode).not.toBe(0);
    expect(bad.stderr.toString()).toContain('garcon-cli has an ELF interpreter');
    await staticExecutorFiles(executor, 'musl');
    await rm(archive);
    await rm(web, { recursive: true });
    expect(run(['glibc', '--executor-only']).exitCode).toBe(0);
    await staticExecutorFiles(executor, 'glibc');
    await writeFile(join(cwd, 'musl-gcc'), `#!/bin/sh
set -eu
test "$*" = '-mno-outline-atomics -static -x c -o /dev/null -'
cat > atomic-probe
grep -q __atomic_fetch_add atomic-probe
`, { mode: 0o755 });
    await writeFile(join(cwd, 'uname'), '#!/bin/sh\necho aarch64\n', { mode: 0o755 });
    await writeFile(join(cwd, 'LICENSE'), 'synthetic license');
    const usage = run(['musl', '--unknown']);
    expect(usage.exitCode).not.toBe(0);
    expect(usage.stderr.toString()).toContain('bash scripts/build-linux.sh aarch64-musl --executor-only');
    expect(run(['aarch64-musl']).exitCode).not.toBe(0);
    expect(run(['aarch64-musl', '--executor-only']).exitCode).toBe(0);
    const contents = Bun.spawnSync(['tar', '-tzf', 'dist/smoke-aarch64-musl.tar.gz'], { cwd });
    expect(contents.stdout.toString().trim().split('\n').sort()).toEqual([
      './', './LICENSE', './garcon-executor-linux-aarch64-musl', './garcon-executor-linux-aarch64-musl.sha256',
    ]);
    await staticExecutorFiles(executor, 'glibc');
    expect(run(['--original']).exitCode).not.toBe(0);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test.skipIf(process.platform !== 'linux')('bundle smoke compares the shell reference with the archived bytes', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-web-smoke-'));
  try {
    const asset = '_app/immutable/entry/start.hash.js';
    await mkdir(join(cwd, '_app/immutable/entry'), { recursive: true });
    await mkdir(join(cwd, 'bin'));
    await writeFile(join(cwd, asset), 'original');
    expect(Bun.spawnSync(['tar', '-cf', 'bin/garcon-web.tar', asset], { cwd }).exitCode).toBe(0);
    const request = (body: string) => async (path: string) => {
      if (path === '/') return new Response(`<script src="/${asset}"></script>`, { headers: { 'Content-Type': 'text/html' } });
      expect(path).toBe(`/${asset}`);
      return new Response(body);
    };
    expect(await smokeWebArchive(cwd, request('original'))).toBe(asset);
    await expect(smokeWebArchive(cwd, request('modified'))).rejects.toThrow();
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});
