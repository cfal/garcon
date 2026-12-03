import { expect, spyOn, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PROJECTION_VERSION } from '../chat-order.js';
import { tracesCli } from '../traces-cli.js';
import { writeTraces } from '../traces.js';
import type { Json } from '../wildcard.js';

test('binding evidence adds strict golden files for the selected lane to its ordinary inventory', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-evidence-files-'));
  const stdout = spyOn(console, 'log').mockImplementation(() => undefined);
  const stderr = spyOn(console, 'error').mockImplementation(() => undefined);
  try {
    const server = join(root, 'integration-tests/tests/server');
    await mkdir(server, { recursive: true });
    for (const name of ['chat-activity-recovery', 'chat-lifecycle', 'executor-restart', 'shell-notes', 'tickets']) {
      await writeFile(join(server, `${name}.test.ts`), '');
    }
    const dir = join(root, 'server/parity');
    const suite = (name: string) => `integration-tests/tests/server/${name}.test.ts`;
    const current = { chatOrder: {}, projection: PROJECTION_VERSION };
    const stale = { ...current, projection: PROJECTION_VERSION - 1 };
    await writeTraces(join(dir, 'suite-traces/controller-dials'), new Map<string, Record<string, Json>>([
      [suite('chat-activity-recovery'), { title: current }],
      [suite('executor-restart'), { title: stale }],
      [suite('tickets'), { title: { broadcasts: {} } }],
    ]));
    await writeTraces(join(dir, 'suite-traces/worker-dials'), new Map([[suite('shell-notes'), { title: current }]]));
    await writeFile(join(dir, 'known-differences.json'), '[]');
    await writeFile(join(dir, 'trace-unstable.json'), '[]');
    await writeFile(join(dir, 'search-rebuild-progress.json'), '[]');
    await writeFile(join(dir, 'suite-trace-regressions.json'), '{"lanes":{}}');

    const run = (lane: string) => tracesCli(['evidence-files', '--lane', lane], root);
    for (const [lane, added] of [['controller-dials', 'executor-restart'], ['worker-dials', 'shell-notes']] as const) {
      expect(await run(lane)).toBe(0);
      const expected = [
        'tests/server/chat-activity-recovery.test.ts', 'tests/server/chat-lifecycle.test.ts', `tests/server/${added}.test.ts`,
      ].join('\n');
      expect(stdout.mock.calls).toEqual([[expected]]);
      expect(stderr.mock.calls).toEqual([[`EVIDENCE FILE ADDED ${lane} tests/server/${added}.test.ts`]]);
      stdout.mockClear();
      stderr.mockClear();
    }

    await rm(join(server, 'executor-restart.test.ts'));
    expect(await run('controller-dials')).toBe(2);
    expect(stdout.mock.calls).toEqual([]);
    expect(stderr.mock.calls).toEqual([[`No suite files match "${suite('executor-restart')}".`]]);
  } finally {
    stdout.mockRestore();
    stderr.mockRestore();
    await rm(root, { recursive: true, force: true });
  }
});
