import { expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import { claudeModelInputText, claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { observeCurrentLedger, type ObservedLedgerRow } from '../../support/ledger-observations.js';
import { LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { createLiveClaudeProtocolProbe } from '../../support/live-claude-protocol-probe.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

const prompt = 'Synthetic Claude ledger input.';
const steer = 'Synthetic Claude ledger steer.';
const command = 'printf %s CLAUDE_CTS_LEDGER_TOOL';
const reply = 'CLAUDE_CTS_LEDGER_REPLY';

function ledgerPath(fixture: IntegrationFixture, chatId: string): string {
  return join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

function value(row: ObservedLedgerRow): Record<string, unknown> {
  return (JSON.parse(row.payload) as { value: Record<string, unknown> }).value;
}

function assertInput(rows: ObservedLedgerRow[], clientMessageId: string, content: string, steer: boolean) {
  const committed = rows.filter((row) => row.clientMessageId === clientMessageId);
  expect(committed).toHaveLength(1);
  expect(committed[0]?.kind).toBe('user-input');
  expect(value(committed[0]!)).toMatchObject({
    clientMessageId, steer, message: { type: 'user-message', content },
  });
}

test('reports a missing Claude executable on the receipt, broadcast, and ledger', async () => {
  const binary = 'garcon-absent-claude-940cc3';
  const error = `Executable not found in $PATH: "${binary}"`;
  await withIntegrationFixture('claude-missing-executable', async (fixture) => {
    const { client, executionDirs } = fixture;
    const chatId = fixture.newChatId();
    const initial = await client.startDirectChat({
      chatId, projectPath: executionDirs.project,
      content: 'Synthetic predecessor input.', agent: fixture.directAgents.anthropic,
    });
    expect((await client.waitForTurnTerminal(chatId, initial.turnId)).type).toBe('agent-run-finished');
    const { chat } = await client.getChatSnapshot(chatId, 0);
    await client.post('/api/v1/chats/agent-handoff', {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: {
        expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch,
        target: { agentId: 'claude', model: 'sonnet' },
      },
    });

    const cursor = client.markEvents();
    const run = liveClaudeRunRequest({ chatId, command: 'Synthetic input after handoff.' });
    const accepted = await client.runChat(run);
    expect(await client.waitForTurnTerminal(chatId, accepted.turnId, {
      afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
    })).toMatchObject({
      type: 'agent-run-failed', clientRequestId: run.clientRequestId, error,
    });
    const receipt = parseAgentTurnReceipt(await client.get(
      `/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${accepted.turnId}`,
    ));
    expect(receipt).toMatchObject({
      state: 'failed', clientRequestId: run.clientRequestId, errorCode: 'INTERNAL_ERROR', error,
    });
    const terminals = observeCurrentLedger(ledgerPath(fixture, chatId))
      .filter((row) => row.kind === 'run-ended').map(value);
    expect(terminals).toMatchObject([
      { outcome: 'finished' },
      { outcome: 'failed', origin: 'provider', error: { code: 'PROVIDER_FAILURE', message: error } },
    ]);
  }, { serverEnvironment: { CLAUDE_BINARY: binary, ANTHROPIC_BASE_URL: 'http://127.0.0.1:1' } });
});

test('[TLV5-L04.01-CLAUDE-SCRIPTED-01] [TLV5-L05.01-CLAUDE-SCRIPTED-01] [TLV5-L06.02-CLAUDE-SCRIPTED-01] commits input before Claude starts and orders the session and turn rows', async () => {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  const probe = createLiveClaudeProtocolProbe(serverEnvironment, { observeLedger: true });
  const follow = 'Resume after the initial observation.';
  const followReply = 'CLAUDE_CTS_LEDGER_RESUMED';
  model.scriptTurn([claudeToolUse('toolu_cts_order', 'Bash', { command })]);
  model.scriptTurn([claudeText(reply)]);
  model.scriptTurn([claudeText(followReply)]);

  try {
    await withIntegrationFixture('claude-scripted-ledger-admission', async (fixture) => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const path = ledgerPath(fixture, chatId);
      await probe.observeLedger(path);
      const request = liveClaudeStartRequest({
        chatId, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      });
      const first = await client.startChat(request);
      expect((await client.waitForTurnTerminal(chatId, first.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const atSpawn = (await probe.readLedgerObservations()).find(({ kind }) => kind === 'spawn');
      if (!atSpawn) throw new Error('The pinned Claude process was not observed starting.');
      assertInput(atSpawn.rows, request.clientMessageId, prompt, false);

      const firstRows = observeCurrentLedger(path);
      const sessions = firstRows.filter(({ kind }) => kind === 'session');
      expect(sessions).toHaveLength(1);
      const providerRows = firstRows.filter(({ kind }) => kind === 'provider-row');
      expect(providerRows.map((row) => value(row).type)).toEqual(['bash-tool-use', 'tool-result', 'assistant-message']);
      const [tool, result, assistant] = providerRows.map(value);
      expect(tool).toMatchObject({ command });
      expect(result).toMatchObject({ toolId: tool?.toolId, isError: false });
      expect(assistant).toMatchObject({ content: reply });
      expect(sessions[0]!.ordinal).toBeLessThan(providerRows[0]!.ordinal);
      expect(firstRows.at(-1)?.kind).toBe('run-ended');
      expect(model.requests()[1]?.toolResults).toContainEqual(expect.objectContaining({
        toolUseId: 'toolu_cts_order', content: expect.stringContaining('CLAUDE_CTS_LEDGER_TOOL'),
      }));

      const resume = liveClaudeRunRequest({ chatId, command: follow, permissionMode: 'bypassPermissions' });
      const second = await client.runChat(resume);
      expect((await client.waitForTurnTerminal(chatId, second.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const atResume = (await probe.readLedgerObservations()).find(
        (entry) => entry.kind === 'input' && entry.input.includes(follow),
      );
      if (!atResume) throw new Error('The pinned Claude process was not observed receiving the resume input.');
      assertInput(atResume.rows, resume.clientMessageId, follow, false);
      const completed = observeCurrentLedger(path);
      expect(completed.slice(0, firstRows.length)).toEqual(firstRows);
      expect(completed.filter(({ kind }) => kind === 'session')).toEqual(sessions);
      expect(completed.slice(firstRows.length).map(({ kind }) => kind)).toEqual(['user-input', 'provider-row', 'run-ended']);
      expect(value(completed.at(-2)!)).toMatchObject({ content: followReply });
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    dispose();
  }
}, 60_000);

test('[TLV5-L04.02-CLAUDE-SCRIPTED-01] commits the addressed steer before the real Claude CLI receives it', async () => {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  const probe = createLiveClaudeProtocolProbe(serverEnvironment, { observeLedger: true });
  const held = model.scriptHeldTurn([claudeToolUse('toolu_cts_steer', 'Bash', { command })]);
  model.scriptTurn([claudeText(reply)]);

  try {
    await withIntegrationFixture('claude-scripted-ledger-steer', async (fixture) => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      await probe.observeLedger(ledgerPath(fixture, chatId));
      const first = await client.startChat(liveClaudeStartRequest({
        chatId, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      }));
      try {
        const original = await held.requested;
        expect(original.lastUserText).toContain(prompt);
        expect(claudeModelInputText(original)).not.toContain(steer);
        const clientMessageId = crypto.randomUUID();
        const delivered = await client.steer({
          chatId, clientMessageId, clientRequestId: crypto.randomUUID(), content: steer,
        });
        expect(delivered).toMatchObject({ status: 'accepted', turnId: first.turnId });
        // The receipt waits for the pipe write, not the probe's log append.
        const steerObservations = async () => (await probe.readLedgerObservations()).filter(
          (entry) => entry.kind === 'input' && entry.input.includes(steer),
        );
        const deadline = performance.now() + 5_000;
        let sent = await steerObservations();
        while (sent.length === 0 && performance.now() < deadline) {
          await Bun.sleep(25);
          sent = await steerObservations();
        }
        expect(sent).toHaveLength(1);
        assertInput(sent[0]!.rows, clientMessageId, steer, true);
        expect(sent[0]!.rows.some(({ kind }) => kind === 'run-ended')).toBe(false);
      } finally {
        held.release();
      }
      expect((await client.waitForTurnTerminal(chatId, first.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const requests = model.requests();
      expect(requests).toHaveLength(2);
      expect(claudeModelInputText(requests[1]!)).toContain(steer);
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    held.release();
    dispose();
  }
}, 60_000);

test('[TLV5-L07.07-CLAUDE-SCRIPTED-01] a fresh CLI startup failure leaves the established source intact', async () => {
  const { model, serverEnvironment, dispose } = await startScriptedClaudeTestEnvironment();
  const rejectStartMarker = 'claude-reject-start';
  const probe = createLiveClaudeProtocolProbe(serverEnvironment, { observeLedger: true, rejectStartMarker });
  const held = model.scriptHeldTurn([claudeText(reply)]);
  const resumedReply = 'CLAUDE_SOURCE_SURVIVED_START_FAILURE';

  try {
    await withIntegrationFixture('claude-scripted-failed-fresh-start', async (fixture) => {
      const { client, executionDirs } = fixture;
      const healthy = fixture.newChatId();
      const rejected = fixture.newChatId();
      const path = ledgerPath(fixture, healthy);
      await probe.observeLedger(path);
      const rejectProject = join(executionDirs.project, 'reject-claude-start');
      await mkdir(rejectProject);
      await writeFile(join(rejectProject, rejectStartMarker), 'reject this project');
      const active = await client.startChat(liveClaudeStartRequest({
        chatId: healthy, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      }));
      try {
        await held.requested;
        const before = observeCurrentLedger(path);
        const refusing = liveClaudeStartRequest({
          chatId: rejected, projectPath: rejectProject, command: 'Fail native startup before readiness.',
        });
        const afterIndex = client.markEvents();
        const attempt = await client.startChat(refusing);
        expect(attempt.status).toBe('accepted');
        expect(await client.waitForTurnTerminal(rejected, attempt.turnId, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS }))
          .toMatchObject({ type: 'agent-run-failed', clientRequestId: refusing.clientRequestId });
        expect(observeCurrentLedger(path)).toEqual(before);
      } finally {
        held.release();
      }
      expect((await client.waitForTurnTerminal(healthy, active.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      model.scriptTurn([claudeText(resumedReply)]);
      const resumed = await client.runChat(liveClaudeRunRequest({
        chatId: healthy, command: 'Resume the established source.', permissionMode: 'bypassPermissions',
      }));
      expect((await client.waitForTurnTerminal(healthy, resumed.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      expect((await probe.readLedgerObservations()).filter(({ kind }) => kind === 'spawn')).toHaveLength(1);
      expect(observeCurrentLedger(path).filter(({ kind }) => kind === 'provider-row')
        .map((row) => value(row).content)).toEqual([reply, resumedReply]);
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    held.release();
    dispose();
  }
}, 60_000);
