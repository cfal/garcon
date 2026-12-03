import { expect, test } from 'bun:test';
import { mkdtempDisposable, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { writeAntigravityLedgerProbe } from '../../support/antigravity-ledger-probe.js';
import { withTimeout } from '../../support/deferred.js';

test.skipIf(process.platform === 'win32').each([
  ['idle stdin', ''],
  ['a partial frame', '{"jsonrpc":"2.0","id":1,"method":"initialize"}'],
])('rejects the ACP start with %s still open', async (_, input) => {
  await using home = await mkdtempDisposable(join(tmpdir(), 'antigravity-rejected-start-'));
  const wrapper = await writeAntigravityLedgerProbe(home.path);
  await writeFile(join(home.path, 'agy-reject-start'), '');
  const child = Bun.spawn([wrapper, 'acp'], {
    cwd: home.path,
    env: { ...process.env, HOME: home.path, SCRIPTED_LEDGER_BUN: process.execPath,
      SCRIPTED_LEDGER_PROBE: fileURLToPath(new URL('../../support/antigravity-ledger-probe.ts', import.meta.url)) },
    stdin: 'pipe', stdout: 'ignore', stderr: 'inherit',
  });
  try {
    if (input) {
      child.stdin.write(input);
      await child.stdin.flush();
    }
    expect(await withTimeout(child.exited, 5_000, () => 'The rejected start did not exit without a complete frame')).toBe(42);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
  }
}, 10_000);
