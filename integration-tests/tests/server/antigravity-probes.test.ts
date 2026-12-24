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
        const rows = completeJsonLines<{
          jsonrpc: string;
          id: number;
          result: { pid?: number; protocolVersion?: number; sessionId?: string };
        }>(text);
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
    expect(await withTimeout(child.exited, 5_000, () => 'Antigravity probe did not finish stopping')).toBe(0);
    const survivors = new Set(findFixtureStrays([marker]).map(({ pid }) => pid));
    expect([...survivors], 'an Antigravity probe child outlived its wrapper').toEqual([]);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
    await reapFixtureStrays([marker], 0);
    await replies.cancel();
  }
}, 20_000);

test.skipIf(process.platform !== 'linux').each([
  { first: 'input EOF', command: null, agentMode: 'handle-term', code: 27, output: 'ready\n' },
  { first: 'input EOF with a signal-killed agent', command: null, agentMode: 'ignore-term', code: 137, output: 'ready\n' },
  { first: 'agent exit', command: 'break-agent', agentMode: 'handle-term', code: 23, output: 'ready\ntail\ndrained\n' },
  { first: 'agent signal', command: 'kill-agent', agentMode: 'handle-term', code: 137, output: 'ready\ndrained\n' },
  { first: 'output exit with agent status 29', command: 'break-output', agentMode: 'handle-term', code: 43, output: 'ready\n' },
  { first: 'output exit with agent status 0', command: 'break-output', agentMode: 'exit-zero', code: 43, output: 'ready\n' },
  { first: 'input failure before normal downstream exits', command: 'break-input', agentMode: 'finish-on-eof', code: 31, output: 'ready\ndrained\n' },
])('joins the probe pipeline after $first without an external stop', async ({ command, agentMode, code, output }) => {
  await using home = await mkdtempDisposable(join(tmpdir(), 'antigravity-pipeline-'));
  const pipeline = fileURLToPath(new URL('../../support/supervised-probe-pipeline.ts', import.meta.url));
  const wrapper = join(home.path, 'wrapper.ts');
  const peer = join(home.path, 'peer.ts');
  await writeFile(wrapper, `
    import { superviseProbePipeline } from ${JSON.stringify(pipeline)};
    const command = [process.execPath, ${JSON.stringify(peer)}];
    process.exitCode = await superviseProbePipeline(
      [...command, 'input'], [...command, 'agent'], [...command, 'output'],
    );
  `);
  await writeFile(peer, String.raw`
    import { createInterface } from 'node:readline';
    const role = process.argv[2];
    const mode = process.env.SYNTHETIC_AGENT_MODE;
    const write = (line) => Bun.write(Bun.stdout, line + '\n');
    let inputEnded = false;
    if (role === 'agent') {
      process.on('SIGTERM', () => {
        if (mode === 'ignore-term') return;
        process.exit(mode === 'exit-zero' ? 0 : inputEnded ? 27 : 29);
      });
      if (mode !== 'finish-on-eof') setInterval(() => {}, 1_000);
    }
    for await (const line of createInterface({ input: process.stdin })) {
      if (role === 'input' && line === 'break-input') process.exit(31);
      if (role === 'agent' && line === 'break-agent') {
        await write('tail');
        process.exit(23);
      }
      if (role === 'agent' && line === 'kill-agent') process.kill(process.pid, 'SIGKILL');
      if (role === 'output' && line === 'break-output') process.exit(43);
      await write(line);
    }
    inputEnded = true;
    if (role === 'output') await write('drained');
  `);

  const marker = configDirMarker(home.path);
  const child = Bun.spawn([process.execPath, wrapper], {
    env: { ...process.env, GARCON_CONFIG_DIR: home.path, SYNTHETIC_AGENT_MODE: agentMode },
    stdin: 'pipe', stdout: 'pipe', stderr: 'inherit',
  });
  const replies = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  const ready = Promise.withResolvers<void>();
  const received = (async () => {
    let text = '';
    for (;;) {
      const chunk = await replies.read();
      if (chunk.done) return text;
      text += chunk.value;
      if (text.startsWith('ready\n')) ready.resolve();
    }
  })();
  try {
    child.stdin.write('ready\n');
    await child.stdin.flush();
    await withTimeout(ready.promise, 5_000, () => 'Probe pipeline did not become ready');
    expect(findFixtureStrays([marker]).filter(({ pid }) => pid !== child.pid)).toHaveLength(3);
    if (command === null) child.stdin.end();
    else {
      child.stdin.write(command + '\n');
      await child.stdin.flush();
    }
    const result = await withTimeout(Promise.all([child.exited, received]), 5_000, () => 'Probe pipeline did not finish after a stage exited');
    expect(result).toEqual([code, output]);
    expect(findFixtureStrays([marker]), 'a pipeline child outlived its wrapper').toEqual([]);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    await child.exited;
    await reapFixtureStrays([marker], 0);
    await replies.cancel();
  }
}, 20_000);
