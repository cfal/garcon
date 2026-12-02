import { expect, test } from 'bun:test';
import { mkdtempDisposable, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { antigravityObservation, HELD_PROMPT_BYTES, writeAntigravityLedgerProbe } from '../../support/antigravity-ledger-probe.js';
import { antigravitySteerProbeEnvironment, waitForSteerProbeMarker, writeAntigravitySteerProbe } from '../../support/antigravity-steer-probe.js';
import { withTimeout } from '../../support/deferred.js';
import { configDirMarker, findFixtureStrays, reapFixtureStrays } from '../../support/fixture-strays.js';
import { completeJsonLines } from '../../support/json-lines.js';

test.skipIf(process.platform !== 'linux').each(['first prompt', 'delayed steer'])('joins the Antigravity probe children when stopped during a held %s', async (kind) => {
  await using home = await mkdtempDisposable(join(tmpdir(), 'antigravity-probe-'));
  const probe = fileURLToPath(new URL('../../support/antigravity-ledger-probe.ts', import.meta.url));
  const steer = 'synthetic-steer';
  const firstPrompt = kind === 'first prompt';
  const wrapper = firstPrompt ? await writeAntigravityLedgerProbe(home.path) : await writeAntigravitySteerProbe(home.path);
  const peer = join(home.path, 'synthetic-agy.ts');
  const executable = join(home.path, 'synthetic-agy');
  const hold = join(home.path, 'agy-hold-prompt');
  await writeFile(executable, '#!/bin/sh\nexec "$SCRIPTED_LEDGER_BUN" "$HOME/synthetic-agy.ts"\n', { mode: 0o700 });
  await writeFile(peer, `
    import { createInterface } from 'node:readline';
    process.on('SIGTERM', () => {});
    setInterval(() => {}, 1_000);
    for await (const line of createInterface({ input: process.stdin })) {
      const { id, method } = JSON.parse(line);
      const result = method === 'initialize' ? { protocolVersion: 1, pid: process.pid } : { sessionId: 'synthetic-session' };
      console.log(JSON.stringify({ jsonrpc: '2.0', id, result }));
    }
  `);
  if (firstPrompt) {
    await writeFile(join(home.path, 'agy-ledger-address'), join(home.path, 'unused.sqlite'));
    await writeFile(hold, '');
  }
  const environment = firstPrompt ? { SCRIPTED_AGY: executable, SCRIPTED_LEDGER_PROBE: probe }
    : antigravitySteerProbeEnvironment(executable, steer);
  const marker = configDirMarker(home.path);
  const child = Bun.spawn([wrapper, 'acp'], {
    cwd: home.path,
    env: { ...process.env, ...environment, HOME: home.path, GARCON_CONFIG_DIR: home.path, SCRIPTED_LEDGER_BUN: process.execPath },
    stdin: 'pipe', stdout: 'pipe', stderr: 'inherit',
  });
  const replies = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  const send = (id: number, method: string, params: object = {}) =>
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
  try {
    send(1, 'initialize');
    send(2, 'session/new');
    await child.stdin.flush();
    const initialized = async () => {
      let text = '';
      for (;;) {
        const chunk = await replies.read();
        if (chunk.done) throw new Error('Ledger probe closed before both ACP replies');
        text += chunk.value;
        const rows = completeJsonLines<{ result: { pid?: number } }>(text);
        if (rows.length >= 2) return rows;
      }
    };
    const opened = await withTimeout(initialized(), 5_000, () => 'Antigravity probe did not finish opening the ACP session');
    expect(opened).toEqual([
      { jsonrpc: '2.0', id: 1, result: { protocolVersion: 1, pid: expect.any(Number) } },
      { jsonrpc: '2.0', id: 2, result: { sessionId: 'synthetic-session' } },
    ]);
    if (firstPrompt) {
      const prompt = JSON.stringify({
        jsonrpc: '2.0', id: 3, method: 'session/prompt',
        params: { prompt: [{ type: 'text', text: 'x'.repeat(HELD_PROMPT_BYTES) }] },
      });
      child.stdin.write(prompt.slice(0, HELD_PROMPT_BYTES));
      await child.stdin.flush();
      const writing = await antigravityObservation({ executionDirs: { home: home.path } }, 'prompt-writing', 5_000);
      expect(writing.source).toBe(String(child.pid));
    } else {
      send(3, 'session/prompt', { prompt: [{ type: 'text', text: steer }] });
      await child.stdin.flush();
      await waitForSteerProbeMarker(home.path, 'steer-written', 5_000);
    }
    const pids = new Set(findFixtureStrays([marker]).filter(({ pid }) => pid !== child.pid).map(({ pid }) => pid));
    expect(pids.has(opened[0]!.result.pid!)).toBe(true);
    expect(pids.size).toBeGreaterThanOrEqual(3);

    child.kill('SIGTERM');
    await withTimeout(child.exited, 5_000, () => 'Ledger probe did not finish stopping');
    const survivors = new Set(findFixtureStrays([marker]).map(({ pid }) => pid));
    expect([...survivors], 'an Antigravity probe child outlived its wrapper').toEqual([]);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
    await reapFixtureStrays([marker], 0);
    await replies.cancel();
  }
}, 20_000);
