import { expect, test } from 'bun:test';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { forceWindowsIpcTeardown, pumpLines } from '../../support/garcon-process.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

test.skipIf(process.platform !== 'win32')('the teardown probe reports a real surviving child', async () => {
  const probe = process.env.GARCON_TEST_RUST_CLI_PROBE;
  if (!probe) throw new Error('The teardown test needs GARCON_TEST_RUST_CLI_PROBE');
  const config = await mkdtemp(join(tmpdir(), 'garcon-teardown-'));
  const listener = Bun.listen({ hostname: '127.0.0.1', port: 0, socket: { data() {} } });
  try {
    const root = Bun.spawn([probe, 'windows-teardown-fixture', config, String(listener.port)], {
      stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
    });
    const ready = new Deferred<number>();
    const stdout = pumpLines(root.stdout, 'stdout', () => {}, line => {
      const pid = Number(line.slice('[stdout] '.length));
      if (!Number.isSafeInteger(pid) || pid <= 0) throw new Error(`Invalid fixture child PID: ${line}`);
      ready.resolve(pid);
    });
    const output = Promise.all([stdout, new Response(root.stderr).text()]);
    try {
      const pid = await withTimeout(Promise.race([ready.promise, output.then(([, stderr]) => {
        throw new Error(`Fixture stopped before the child was held: ${stderr}`);
      })]), 10_000, () => 'Fixture child did not connect to its hold socket');
      expect(await throwingRejectionOf(forceWindowsIpcTeardown(root, 'controller', config, () => {}))).toThrow(
        new RegExp(`ipc-restart-probe\\.exe.*pid ${pid}, creation FILETIME \\d+\\) survived forced teardown; parent pid ${root.pid}, creation FILETIME \\d+`, 'i'),
      );
    } finally {
      listener.stop(true);
      if (root.exitCode === null && root.signalCode === null) root.kill();
      await withTimeout(Promise.all([root.exited, output]), 10_000, () => 'Fixture output did not close after releasing the child');
    }
  } finally {
    await rm(config, { recursive: true, force: true });
  }
}, 50_000);
