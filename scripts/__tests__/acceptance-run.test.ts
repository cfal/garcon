import { expect, test } from 'bun:test';
import { copyFile, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

for (const fault of ['none', 'exit', 'missing clip', 'wrong id', 'missing result']) {
  test('recording child with fault ' + fault, async () => {
    const root = await mkdtemp(join(tmpdir(), 'acceptance-run-'));
    try {
      const tests = join(root, 'integration-tests/tests/acceptance');
      await mkdir(tests, { recursive: true });
      for (const file of ['scripts/acceptance-run.ts', 'scripts/acceptance-binaries.ts', 'integration-tests/acceptance/catalog.ts']) {
        await mkdir(join(root, file, '..'), { recursive: true });
        await copyFile(join(import.meta.dir, '../..', file), join(root, file));
      }
      await Bun.write(join(root, 'scripts/prepare-integration-binaries.ts'), 'export {};');
      await Bun.write(join(tests, 'chat-send.test.ts'), `
        import { test } from 'bun:test';
        test('record', async () => {
          const dir = process.env.GARCON_ACCEPTANCE_DIRECTORY;
          const fault = ${JSON.stringify(fault)};
          const id = fault === 'wrong id' ? 'settings' : 'chat-send';
          const clip = 'chat-send.webm';
          if (fault !== 'missing clip') await Bun.write(dir + '/' + clip, 'clip');
          if (fault !== 'missing result') await Bun.write(dir + '/chat-send.json', JSON.stringify({ id, result: 'passed', clip }));
          if (fault === 'exit') throw new Error('failed after recording');
        });
      `);
      const child = Bun.spawnSync([process.execPath, 'scripts/acceptance-run.ts', '--record', '--scenario', 'chat-send'], { cwd: root });
      const passed = fault === 'none';
      expect(child.exitCode, child.stderr.toString()).toBe(passed ? 0 : 1);
      const report = await Bun.file(join(root, 'integration-tests/artifacts/acceptance/report.json')).json();
      expect(report.scenarios).toHaveLength(1);
      expect(report.scenarios[0]).toMatchObject({
        id: 'chat-send', result: passed ? 'passed' : 'failed',
        clip: passed || fault === 'exit' ? 'chat-send.webm' : null,
      });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}
