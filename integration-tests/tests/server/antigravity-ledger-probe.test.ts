import { expect, test } from 'bun:test';
import { mkdtempDisposable, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { antigravityObservation, HELD_PROMPT_BYTES, writeAntigravityLedgerProbe } from '../../support/antigravity-ledger-probe.js';
import { withTimeout } from '../../support/deferred.js';
import { configDirMarker, findFixtureStrays, reapFixtureStrays } from '../../support/fixture-strays.js';
import { completeJsonLines } from '../../support/json-lines.js';

test.skipIf(process.platform !== 'linux')('joins agy and the output relay when stopped during a held first prompt', async () => {
  await using home = await mkdtempDisposable(join(tmpdir(), 'antigravity-probe-'));
  const probe = fileURLToPath(new URL('../../support/antigravity-ledger-probe.ts', import.meta.url));
  const wrapper = await writeAntigravityLedgerProbe(home.path);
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
      const result = method === 'initialize' ? { protocolVersion: 1 } : { sessionId: 'synthetic-session' };
      console.log(JSON.stringify({ jsonrpc: '2.0', id, result }));
    }
  `);
  await writeFile(join(home.path, 'agy-ledger-address'), join(home.path, 'unused.sqlite'));
  await writeFile(hold, '');
  const marker = configDirMarker(home.path);
  const child = Bun.spawn([wrapper, 'acp'], {
    cwd: home.path,
    env: { ...process.env, HOME: home.path, GARCON_CONFIG_DIR: home.path,
      SCRIPTED_AGY: executable, SCRIPTED_LEDGER_BUN: process.execPath, SCRIPTED_LEDGER_PROBE: probe },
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
        const rows = completeJsonLines(text);
        if (rows.length >= 2) return rows;
      }
    };
    expect(await withTimeout(initialized(), 5_000, () => 'Ledger probe did not finish opening the ACP session')).toEqual([
      { jsonrpc: '2.0', id: 1, result: { protocolVersion: 1 } },
      { jsonrpc: '2.0', id: 2, result: { sessionId: 'synthetic-session' } },
    ]);
    const prompt = JSON.stringify({
      jsonrpc: '2.0', id: 3, method: 'session/prompt',
      params: { prompt: [{ type: 'text', text: 'x'.repeat(HELD_PROMPT_BYTES) }] },
    });
    child.stdin.write(prompt.slice(0, HELD_PROMPT_BYTES));
    await child.stdin.flush();
    const writing = await antigravityObservation({ executionDirs: { home: home.path } }, 'prompt-writing', 5_000);
    expect(writing.source).toBe(String(child.pid));
    const members = await Promise.all(findFixtureStrays([marker]).map(async ({ pid }) => ({
      pid, args: (await readFile(`/proc/${pid}/cmdline`, 'utf8')).split('\0'),
    })));
    const agent = members.find(({ args }) => args.includes(peer));
    const output = members.find(({ args }) => args.includes(probe) && args.includes('output'));
    expect(agent).toBeDefined();
    expect(output).toBeDefined();

    child.kill('SIGTERM');
    await withTimeout(child.exited, 5_000, () => 'Ledger probe did not finish stopping');
    const survivors = findFixtureStrays([marker]).filter(({ pid }) => pid === agent?.pid || pid === output?.pid);
    expect(survivors.map(({ pid }) => pid), 'agy or its output relay outlived the wrapper').toEqual([]);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
    await reapFixtureStrays([marker], 0);
    await replies.cancel();
  }
}, 20_000);
