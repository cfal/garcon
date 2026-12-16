import { expect, test } from 'bun:test';
import { assertWindowsX64, powerShellStartup, removeWindowsSmokeRoot, waitForExecutorExit, windowsReopenTimeoutMs } from '../windows-dist-smoke.ts';

test('Windows bundle executables require PE32+ and AMD64', () => {
  const header = Buffer.alloc(256);
  header.write('MZ');
  header.writeUInt32LE(128, 0x3c);
  header.writeUInt32LE(0x4550, 128);
  header.writeUInt16LE(0x8664, 132);
  header.writeUInt16LE(0x20b, 152);
  expect(() => assertWindowsX64(header)).not.toThrow();
  for (const offset of [0, 0x3c, 128, 132, 152]) {
    const invalid = Buffer.from(header);
    invalid[offset] ^= 1;
    expect(() => assertWindowsX64(invalid)).toThrow();
  }
  expect(() => assertWindowsX64(header.subarray(0, 140))).toThrow();
});

test.skipIf(process.platform !== 'linux')('Windows dist requires prebuilt web and stages only the verified inventory', async () => {
  const { mkdtemp, mkdir, readFile, rm, writeFile } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const cwd = await mkdtemp(join(tmpdir(), 'dist witness '));
  try {
    const target = 'x86_64-pc-windows-msvc';
    const bin = join(cwd, 'out', target, 'dist');
    await mkdir(bin, { recursive: true });
    const names = ['garcon-controller', 'garcon-executor', 'garcon-cli'];
    for (const name of names) await writeFile(join(bin, name + '.exe'), name);
    await writeFile(join(cwd, 'rustc'), `#!/bin/sh\necho host: ${target}\n`, { mode: 0o755 });
    await writeFile(join(cwd, 'cargo'), '#!/bin/sh\necho "$*" >> builds\n', { mode: 0o755 });
    await writeFile(join(cwd, 'sha256sum'), `#!/bin/sh
test "$1" = -b || exit 1
/usr/bin/sha256sum "$@" | awk '{ print $0 "\\r" }'
`, { mode: 0o755 });
    const run = (...args: string[]) => Bun.spawnSync(['bash', join(import.meta.dir, '../build-windows.sh'), 'windows-x64', ...args], {
      cwd, env: { ...process.env, CARGO_TARGET_DIR: 'out', PATH: cwd + ':' + process.env.PATH },
    });
    expect(run().exitCode).not.toBe(0);
    await writeFile(join(cwd, 'garcon-web.tar'), 'web');
    expect(run('--executor-only').exitCode).not.toBe(0);
    expect(run().exitCode).toBe(0);
    expect(await readFile(join(cwd, 'builds'), 'utf8')).toBe(
      'build --locked --profile dist --target ' + target + names.map(name => ' --bin ' + name).join('') + '\n');
    const stage = join(cwd, 'dist/smoke-windows-x64');
    const manifest = await readFile(join(stage, 'SHA256SUMS'), 'utf8');
    expect(manifest.endsWith('\n')).toBe(true);
    const lines = manifest.slice(0, -1).split('\n');
    for (const line of lines) expect(line).toMatch(/^[0-9a-f]{64}  .+$/);
    expect(lines.map(line => line.slice(66))).toEqual(
      [...names.map(name => 'bin/' + name + '.exe'), 'bin/garcon-web.tar'].sort());
    const verify = () => Bun.spawnSync(['sha256sum', '--check', '--strict', 'SHA256SUMS'], { cwd: stage });
    expect(verify().exitCode).toBe(0);
    await writeFile(join(stage, 'bin/garcon-web.tar'), 'corrupt');
    expect(verify().exitCode).not.toBe(0);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('managed Local retirement accepts an already absent child and observes delayed exit', async () => {
  let calls = 0;
  await waitForExecutorExit(21, 42, (controller, pid, remaining) => {
    expect([controller, pid]).toEqual([21, 42]);
    expect(remaining).toBeGreaterThan(0);
    return ++calls === 1;
  });
  expect(calls).toBe(2);
  await waitForExecutorExit(21, 42, () => false);
});

test('managed Local retirement propagates process query failures', async () => {
  await expect(waitForExecutorExit(21, 42, () => {
    throw new Error('query failed');
  })).rejects.toThrow('query failed');
});

test('PowerShell startup answers split cursor queries and requests exit once', () => {
  const input: string[] = [];
  const consume = powerShellStartup(data => input.push(data));
  consume('banner\x1b[');
  expect(input).toEqual([]);
  consume('6n');
  consume('PS C:\\> \x1b[6n');
  expect(input).toEqual(['\x1b[1;1R', 'exit 0\r', '\x1b[1;1R']);
  const prompt = powerShellStartup(data => input.push(data));
  prompt('PS C:\\> ');
  expect(input.at(-1)).toBe('exit 0\r');
});

test('Windows smoke retries a busy directory and reports other errors immediately', async () => {
  let calls = 0;
  await removeWindowsSmokeRoot('fixture', async (path, options) => {
    expect(path).toBe('fixture');
    expect(options).toEqual({ recursive: true, force: true });
    if (++calls === 1) throw Object.assign(new Error('busy'), { code: 'EBUSY' });
  });
  expect(calls).toBe(2);
  await expect(removeWindowsSmokeRoot('fixture', async () => {
    calls++;
    throw Object.assign(new Error('denied'), { code: 'EACCES' });
  })).rejects.toThrow('denied');
  expect(calls).toBe(3);
});

test('Windows reopen allows lease recovery without modifying either lock', async () => {
  const { mkdtemp, mkdir, rm, stat } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const root = await mkdtemp(join(tmpdir(), 'reopen-'));
  try {
    expect(await windowsReopenTimeoutMs(root)).toBe(30_000);
    for (const name of ['workspace', 'config']) {
      const lock = join(root, name, '.garcon-workspace.lock');
      await mkdir(lock, { recursive: true });
      const before = await stat(lock);
      expect(await windowsReopenTimeoutMs(root)).toBe(70_000);
      expect((await stat(lock)).mtimeMs).toBe(before.mtimeMs);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
