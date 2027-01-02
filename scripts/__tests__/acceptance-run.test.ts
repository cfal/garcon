import { expect, test } from 'bun:test';
import { copyFile, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

test.each([
  ['a recorded journey', `await Bun.write(clip, 'clip');`, 'passed'],
  ['a journey without a clip', '', 'failed'],
  ['a failure after recording', `await Bun.write(clip, 'clip'); throw new Error('failed');`, 'failed'],
])('%s', async (_, body, result) => {
  const root = await mkdtemp(join(tmpdir(), 'acceptance-run-'));
  try {
    for (const file of ['scripts/acceptance-run.ts', 'integration-tests/acceptance/catalog.ts']) {
      await mkdir(join(root, file, '..'), { recursive: true });
      await copyFile(join(import.meta.dir, '../..', file), join(root, file));
    }
    await Bun.write(join(root, 'scripts/prepare-integration-binaries.ts'), 'export {};');
    await Bun.write(join(root, 'integration-tests/tests/acceptance/chat-send.test.ts'), `
      import { test } from 'bun:test';
      const clip = process.env.GARCON_ACCEPTANCE_DIRECTORY + '/chat-send.webm';
      test('record', async () => { ${body} });
    `);
    await Bun.write(join(root, 'integration-tests/artifacts/acceptance/chat-send.webm'), 'clip of an earlier run');
    const run = (...args: string[]) => Bun.spawnSync(['bun', 'scripts/acceptance-run.ts', ...args], { cwd: root }).exitCode;
    expect(run('--record', '--scenario', 'chat-send')).toBe(result === 'passed' ? 0 : 1);
    expect(await Bun.file(join(root, 'integration-tests/artifacts/acceptance/results.json')).json()).toEqual({ 'chat-send': result });
    expect(run('--record')).toBe(1);
    expect(run('--record', '--scenario', 'chat-sent')).toBe(1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
