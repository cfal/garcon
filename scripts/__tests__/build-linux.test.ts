import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bundleFiles, staticExecutorFiles } from '../release-assets.js';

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
case "$6" in
  x86_64-unknown-linux-gnu) test "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS" = '-C target-feature=+crt-static --cfg getrandom_backend="linux_getrandom"' ;;
  x86_64-unknown-linux-musl)
    test "$CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER" = musl-gcc
    test "$CC_x86_64_unknown_linux_musl" = musl-gcc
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
      cwd, env: { ...process.env, PATH: `${cwd}:${process.env.PATH}`, CARGO_TARGET_DIR: 'out', DYNAMIC: dynamic },
    });
    for (const libc of ['glibc', 'musl']) {
      const result = run(libc === 'glibc' ? [] : [libc]);
      expect(result.stderr.toString()).toBe('');
      expect(result.exitCode).toBe(0);
      const files = await bundleFiles(bundle);
      expect(files).not.toContain('web/build/.garcon-build-input-hash');
      const standalone = await staticExecutorFiles(executor, libc);
      for (const name of ['garcon-executor', 'garcon-monty-worker']) {
        const binary = `${name}-linux-x86_64-${libc}`;
        expect(standalone).toContain(binary);
        expect(await readFile(join(executor, binary))).toEqual(await readFile(join(bundle, 'bin', name)));
      }
    }
    const builds = await readFile(join(cwd, 'builds'), 'utf8');
    expect(builds.trim().split('\n')).toEqual(['gnu', 'musl'].map(target =>
      `build --locked --profile dist --target x86_64-unknown-linux-${target} --bin garcon-executor --bin garcon-monty-worker --bin garcon-controller --bin garcon-cli`));
    const worker = run(['glibc', '--executor-only'], 'out/x86_64-unknown-linux-gnu/dist/garcon-monty-worker');
    expect(worker.exitCode).not.toBe(0);
    expect(worker.stderr.toString()).toContain('garcon-monty-worker has an ELF interpreter');
    const bad = run([], 'out/x86_64-unknown-linux-gnu/dist/garcon-cli');
    expect(bad.exitCode).not.toBe(0);
    expect(bad.stderr.toString()).toContain('garcon-cli has an ELF interpreter');
    await staticExecutorFiles(executor, 'musl');
    await rm(web, { recursive: true });
    expect(run(['glibc', '--executor-only']).exitCode).toBe(0);
    await staticExecutorFiles(executor, 'glibc');
    expect(run(['--original']).exitCode).not.toBe(0);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});
