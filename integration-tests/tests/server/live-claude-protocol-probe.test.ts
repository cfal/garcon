import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  createLiveClaudeProtocolProbe,
  type LiveClaudeContextObservation,
  type LiveClaudeLedgerObservation,
} from '../../support/live-claude-protocol-probe.js';
import { liveClaudeServerEnvironment } from '../../support/live-claude.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

describe('live Claude testing configuration', () => {
  const environment = {
    CLAUDE_TESTING_KEY: 'synthetic-claude-key',
    CODEX_TESTING_KEY: 'synthetic-unused-codex-key',
    CLAUDE_TESTING_BASE_URL: 'https://model.invalid/anthropic',
    CLAUDE_TESTING_MODEL: 'integration-live-model',
  };
  const savedEnvironment = Object.fromEntries(Object.keys(environment).map(name => [name, process.env[name]]));

  beforeEach(() => { Object.assign(process.env, environment); });
  afterEach(() => {
    for (const [name, value] of Object.entries(savedEnvironment)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
  });

  test.each(['CLAUDE_TESTING_KEY', 'CLAUDE_TESTING_BASE_URL', 'CLAUDE_TESTING_MODEL'])(
    'requires explicit %s without falling back to another lane', async name => {
      delete process.env[name];
      expect(await throwingRejectionOf(liveClaudeServerEnvironment())).toThrow(
        `${name} is required for live Claude integration tests.`,
      );
    },
  );

  test('passes only its configured credential to the isolated Claude process', async () => {
    const serverEnvironment = await liveClaudeServerEnvironment();
    expect(serverEnvironment).toMatchObject({
      ANTHROPIC_API_KEY: environment.CLAUDE_TESTING_KEY,
      ANTHROPIC_AUTH_TOKEN: '',
      ANTHROPIC_BASE_URL: environment.CLAUDE_TESTING_BASE_URL,
      ANTHROPIC_MODEL: environment.CLAUDE_TESTING_MODEL,
    });
    expect(JSON.stringify(serverEnvironment)).not.toContain(environment.CODEX_TESTING_KEY);
  });
});

describe('live Claude protocol probe', () => {
  test.each([false, true])('observes controls without retaining private values (invalidate context: %j)', async invalidateContextUsage => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-claude-probe-'));
    try {
      const commandUuid = crypto.randomUUID();
      const fakeBinary = join(root, 'fake-claude');
      const ignoredReceipt = {
        sources: [], model: 'ignored-model', rawMaxTokens: 100, autocompactSource: 'env',
      };
      const ignoredFrames = [
        null,
        [],
        { type: 'assistant', response: { subtype: 'success', response: ignoredReceipt } },
        { type: 'control_response', response: { subtype: 'error', response: ignoredReceipt } },
        { type: 'control_response', response: null },
        { type: 'control_response', response: { subtype: 'success', response: null } },
      ];
      const ignoredOutput = ['not JSON', ...ignoredFrames.map(frame => JSON.stringify(frame))].join('\n') + '\n';
      await writeFile(fakeBinary, `#!/usr/bin/env bun
process.stdout.write(${JSON.stringify(ignoredOutput)});
console.log(JSON.stringify({
  type: 'command_lifecycle',
  state: 'started',
  command_uuid: ${JSON.stringify(commandUuid)},
}));
console.log(JSON.stringify({ type: 'assistant', message: { content: 'private output' } }));
console.log(JSON.stringify({
  type: 'result',
  terminal_reason: 'aborted_tools',
  user_message_uuid: ${JSON.stringify(commandUuid)},
}));
console.log(JSON.stringify({
  type: 'result',
  terminal_reason: 'aborted_streaming',
}));
console.log(JSON.stringify({
  type: 'control_response',
  response: {
    subtype: 'success',
    response: { cancelled: ['private-uuid'], still_queued: [] },
  },
}));
console.log(JSON.stringify({
  type: 'control_response',
  response: {
    subtype: 'success',
    response: { sources: [{ source: 'flagSettings', settings: { env: { SYNTHETIC_KEY: 'private-value' } } }] },
  },
}));
console.log(JSON.stringify({
  type: 'control_response',
  response: {
    subtype: 'success',
    response: { model: 'custom[1m]', rawMaxTokens: 850000, autocompactSource: 'env' },
  },
}));
console.log(JSON.stringify({ type: 'system', subtype: 'compact_boundary' }));
`, { mode: 0o700 });
      const environment = { CLAUDE_BINARY: fakeBinary };
      const probe = createLiveClaudeProtocolProbe(environment, { invalidateContextUsage });
      await probe.prepareWorkspace({
        root,
        config: join(root, 'config'),
        workspace: join(root, 'workspace'),
        project: join(root, 'project'),
        home: join(root, 'home'),
      });

      const child = Bun.spawn([environment.CLAUDE_BINARY], {
        env: { ...process.env, ...environment },
        stdout: 'pipe',
        stderr: 'pipe',
      });
      const output = await new Response(child.stdout).text();
      expect(await child.exited).toBe(0);
      expect(output.startsWith(ignoredOutput)).toBe(true);
      expect(output).toContain('private output');
      expect(output).toContain('private-value');
      const forwardedWindow = invalidateContextUsage ? 0 : 850000;
      expect(output).toContain(`"rawMaxTokens":${forwardedWindow}`);

      expect(await probe.waitForInputStarted()).toBe(commandUuid);
      expect(await probe.waitForTerminal()).toEqual({
        reason: 'aborted_tools',
        userMessageUuid: commandUuid,
      });
      expect(await probe.waitForTerminal(2)).toEqual({
        reason: 'aborted_streaming',
        userMessageUuid: null,
      });
      expect(await probe.waitForInterruptReceipt()).toEqual({
        cancelledCount: 1,
        stillQueuedCount: 0,
      });
      expect(await probe.readInterruptReceipts()).toEqual([{
        cancelledCount: 1,
        stillQueuedCount: 0,
      }]);
      expect(await probe.readContextObservations()).toEqual([
        { type: 'flag-environment', processId: expect.any(Number), keys: ['SYNTHETIC_KEY'] },
        { type: 'context-window', processId: expect.any(Number), model: 'custom[1m]', source: 'env', window: 850000 },
        { type: 'compact-boundary', processId: expect.any(Number) },
      ]);
      const persistedProbeData = [
        await readFile(join(root, 'claude-started-inputs'), 'utf8'),
        await readFile(join(root, 'claude-terminal-results'), 'utf8'),
        await readFile(join(root, 'claude-interrupt-receipts'), 'utf8'),
        await readFile(join(root, 'claude-context-observations'), 'utf8'),
      ].join('\n');
      expect(persistedProbeData).not.toContain('private output');
      expect(persistedProbeData).not.toContain('private-uuid');
      expect(persistedProbeData).not.toContain('private-value');
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
});

describe('live Claude protocol probe observation files', () => {
  test('reads only newline-terminated records while the forwarder is mid-append', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-claude-probe-'));
    try {
      const probe = createLiveClaudeProtocolProbe({ CLAUDE_BINARY: join(root, 'fake-claude') }, { observeLedger: true });
      await probe.prepareWorkspace({
        root,
        config: join(root, 'config'),
        workspace: join(root, 'workspace'),
        project: join(root, 'project'),
        home: join(root, 'home'),
      });
      const spawn: LiveClaudeLedgerObservation = { kind: 'spawn', rows: [] };
      const input = JSON.stringify({ kind: 'input', input: 'Synthetic steer', rows: [] });
      // A read that lands inside an append sees the record cut inside a string.
      const torn = input.slice(0, input.indexOf('steer'));
      await writeFile(join(root, 'claude-ledger-observations'), `${JSON.stringify(spawn)}\n${torn}`);
      expect(await probe.readLedgerObservations()).toEqual([spawn]);
      await writeFile(join(root, 'claude-ledger-observations'), `${JSON.stringify(spawn)}\n${input}\n`);
      expect(await probe.readLedgerObservations()).toEqual([spawn, JSON.parse(input)]);

      const boundary: LiveClaudeContextObservation = { type: 'compact-boundary', processId: 1 };
      const window = JSON.stringify({ type: 'context-window', processId: 1, model: 'synthetic', source: 'env', window: 1 });
      await writeFile(
        join(root, 'claude-context-observations'),
        `${JSON.stringify(boundary)}\n${window.slice(0, window.indexOf('synthetic'))}`,
      );
      expect(await probe.readContextObservations()).toEqual([boundary]);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
});
