import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { isolatedEnvironment } from '../../../../integration-tests/support/garcon-process.js';
import { assertSuiteShell } from '../suite-shell.js';

test('requires the recorded sh spelling and a dash target', async () => {
  const cwd = resolve('integration-tests');
  const paths: string[] = [];
  await assertSuiteShell(cwd, async (actualCwd, path) => {
    expect(actualCwd).toBe(cwd);
    paths.push(path);
    return { command: '/usr/bin/sh', target: '/usr/bin/dash' };
  });
  expect(paths[0]?.split(delimiter)[0]).toBe(join(cwd, 'node_modules', '.bin'));
  expect(paths).toContain(isolatedEnvironment(cwd).PATH!);
  await expect(assertSuiteShell(cwd, async (_, path) => ({
    command: path === paths[0] ? '/usr/bin/sh' : '/usr/local/bin/sh', target: '/usr/bin/dash',
  }))).rejects.toThrow('found "/usr/local/bin/sh"');
  for (const [found, detail] of [
    [{ command: '/bin/sh', target: '/usr/bin/dash' }, 'found "/bin/sh"'],
    [{ command: '/usr/bin/sh', target: '/usr/bin/bash' }, 'resolving to "/usr/bin/bash"'],
    [{ command: '/usr/bin/sh' }, 'found "/usr/bin/sh"'],
    [{}, 'found (not found)'],
  ] as const) {
    await expect(assertSuiteShell(cwd, async () => found)).rejects.toThrow(detail);
  }
  await expect(assertSuiteShell(cwd, async () => { throw new Error('first line\nsecond line'); })).rejects.toThrow(
    'lookup failed: "first line\\nsecond line".',
  );
});

test('evidence and recording stop with one setup error when workspace sh shadows dash', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-suite-shell-'));
  try {
    const bin = join(root, 'integration-tests/node_modules/.bin');
    await mkdir(bin, { recursive: true });
    const shadow = join(bin, 'sh');
    await writeFile(shadow, '#!/usr/bin/sh\nexit 99\n', { mode: 0o700 });
    for (const [module, method, args] of [
      ['suites-cli.ts', 'suitesCli', ['--left', 'original,original,original', '--right', 'rust,rust,rust',
        '--lanes', 'local', '--evidence', 'a'.repeat(40), 'tests/server/fixture.test.ts']],
      ['traces-cli.ts', 'tracesCli', ['record', '--strict', '--suite', 'tests/server/fixture.test.ts', '--out', root]],
    ] as const) {
      const path = resolve(import.meta.dir, '..', module);
      const check = Bun.spawn([process.execPath, '-e',
        `import { ${method} } from ${JSON.stringify(path)}; process.exitCode = await ${method}(${JSON.stringify(args)}, ${JSON.stringify(root)});`],
      { stdout: 'pipe', stderr: 'pipe' });
      const [exit, stdout, stderr] = await Promise.all([check.exited, new Response(check.stdout).text(), new Response(check.stderr).text()]);
      expect({ exit, stdout, stderr }).toEqual({
        exit: 2, stdout: '',
        stderr: `Shell setup: command -v sh must be /usr/bin/sh resolving to dash; found "${shadow}".\n`,
      });
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
