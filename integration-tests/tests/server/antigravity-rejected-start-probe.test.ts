import { expect, test } from 'bun:test';
import { mkdtempDisposable, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { writeAntigravityLedgerProbe } from '../../support/antigravity-ledger-probe.js';
import { withTimeout } from '../../support/deferred.js';

const initialize = '{"jsonrpc":"2.0","id":1,"method":"initialize"}';

test.skipIf(process.platform === 'win32').each([
  { state: 'idle stdin', input: '', complete: false },
  { state: 'a partial frame', input: initialize, complete: false },
  { state: 'a complete frame', input: initialize + '\n', complete: true },
])('rejects the ACP start with $state', async ({ input, complete }) => {
  await using home = await mkdtempDisposable(join(tmpdir(), 'antigravity-rejected-start-'));
  const wrapper = await writeAntigravityLedgerProbe(home.path);
  await writeFile(join(home.path, 'agy-reject-start'), '');
  const child = Bun.spawn([wrapper, 'acp'], {
    cwd: home.path,
    env: { ...process.env, HOME: home.path, SCRIPTED_LEDGER_BUN: process.execPath,
      SCRIPTED_LEDGER_REJECT_TIMEOUT_MS: complete ? undefined : '2000',
      SCRIPTED_LEDGER_PROBE: fileURLToPath(new URL('../../support/antigravity-ledger-probe.ts', import.meta.url)) },
    stdin: 'pipe', stdout: 'ignore', stderr: 'inherit',
  });
  try {
    if (input) {
      child.stdin.write(input);
      await child.stdin.flush();
    }
    expect(await withTimeout(child.exited, 5_000, () => 'The rejected start did not exit')).toBe(42);
    const sources = join(home.path, 'agy-rejected-sources');
    if (complete) expect(await readFile(sources, 'utf8')).toBe(`${child.pid}\n`);
    else expect(await Bun.file(sources).exists()).toBe(false);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
  }
}, 10_000);
