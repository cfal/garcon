import { describe, expect, test } from 'bun:test';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  antigravityAcpFrames,
  antigravityLedgerProbeOptions,
  antigravityObservation,
  antigravityObservations,
  readScriptedLedgerRows,
  scriptedLedgerPath,
  storedValue,
  watchAntigravityLedger,
} from '../../support/antigravity-ledger-probe.js';
import { assistantContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { geminiFunctionCall, geminiText } from '../../support/fake-gemini-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  ANTIGRAVITY_BINARY,
  antigravityAgentSessionId,
  scriptedAntigravityRunRequest,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  waitForScriptedFixtureSettings,
} from '../../support/scripted-antigravity.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

const FIRST = 'Synthetic Antigravity initial ledger input';
const RESUME = 'Synthetic Antigravity resumed ledger input';
const STEER = 'Synthetic Antigravity ledger steer';
const TIMEOUT_MS = 120_000;

function assertCommitted(rows: ReturnType<typeof readScriptedLedgerRows>, id: string, content: string, steer: boolean) {
  const input = rows.filter(row => row.clientMessageId === id);
  expect(input).toHaveLength(1);
  expect(input[0]!.kind).toBe('user-input');
  expect(storedValue(input[0]!)).toMatchObject({
    clientMessageId: id, steer, message: { type: 'user-message', content },
  });
}

describe.skipIf(!ANTIGRAVITY_BINARY || process.platform === 'win32')('scripted Antigravity ledger', () => {
  test('commits input before agy starts and retains one session fact before provider output', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    try {
      environment.model.scriptTurn([geminiText('Synthetic first reply')]);
      environment.model.scriptTurn([geminiText('Synthetic resumed reply')]);
      await withIntegrationFixture('antigravity-ledger-start', async (fixture) => {
        const chatId = fixture.newChatId();
        const path = await watchAntigravityLedger(fixture, chatId);
        const start = scriptedAntigravityStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: FIRST });
        const cursor = fixture.client.markEvents();
        const first = await fixture.client.startChat(start);
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const firstObservations = await antigravityObservations(fixture);
        expect(firstObservations.map(entry => entry.method)).toEqual(['source-start', 'initialize', 'session/new', 'session/prompt']);
        const firstPrompt = firstObservations[3]!;
        expect(firstPrompt.texts.join('\n')).toContain(FIRST);
        for (const observed of firstObservations) {
          assertCommitted(observed.rows, start.clientMessageId, FIRST, false);
        }
        const firstRows = readScriptedLedgerRows(path);
        const sessions = firstRows.filter(row => row.kind === 'session');
        expect(sessions).toHaveLength(1);
        const output = firstRows.filter(row => row.kind === 'provider-row');
        expect(output).not.toHaveLength(0);
        expect(storedValue(output[0]!)).toMatchObject({ type: 'assistant-message', content: 'Synthetic first reply' });
        expect(sessions[0]!.ordinal).toBeLessThan(output[0]!.ordinal);
        expect(firstRows.at(-1)?.kind).toBe('run-ended');

        const nativeSession = await antigravityAgentSessionId(fixture, chatId);
        await fixture.restartGarcon();
        const resumeCursor = fixture.client.markEvents();
        const resume = scriptedAntigravityRunRequest({ chatId, command: RESUME });
        const second = await fixture.client.runChat(resume);
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, second.turnId, {
          afterIndex: resumeCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const resumed = (await antigravityObservations(fixture)).slice(firstObservations.length);
        expect(resumed.map(entry => entry.method)).toEqual(['source-start', 'initialize', 'session/resume', 'session/prompt']);
        for (const observed of resumed) {
          expect(observed.source).not.toBe(firstPrompt.source);
          assertCommitted(observed.rows, resume.clientMessageId, RESUME, false);
        }
        expect(resumed[3]!.texts.join('\n')).toContain(RESUME);
        expect(await antigravityAgentSessionId(fixture, chatId)).toBe(nativeSession);
        const final = readScriptedLedgerRows(path);
        expect(final.slice(0, firstRows.length)).toEqual(firstRows);
        expect(final.filter(row => row.kind === 'session')).toEqual(sessions);
        expect(final.slice(firstRows.length).map(row => row.kind)).toEqual(['user-input', 'provider-row', 'run-ended']);
        expect(storedValue(final.at(-2)!)).toMatchObject({ type: 'assistant-message', content: 'Synthetic resumed reply' });
        environment.model.assertSettled();
      }, { ...antigravityLedgerProbeOptions(environment), executorReadiness: 'primary-and-bulk' });
    } finally { environment.dispose(); }
  }, TIMEOUT_MS);

  test('commits the exact steer before writing the ACP prompt', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    const held = environment.model.scriptHeldTurn([geminiText('Synthetic original reply')]);
    environment.model.scriptTurn([geminiText('Synthetic steered reply')]);
    try {
      await withIntegrationFixture('antigravity-ledger-steer', async (fixture) => {
        const chatId = fixture.newChatId();
        await watchAntigravityLedger(fixture, chatId);
        const cursor = fixture.client.markEvents();
        const first = await fixture.client.startChat(scriptedAntigravityStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: FIRST,
        }));
        const clientMessageId = crypto.randomUUID();
        try {
          await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not request the first turn');
          expect(await fixture.client.steer({
            chatId, clientMessageId, clientRequestId: crypto.randomUUID(), content: STEER,
          })).toMatchObject({ status: 'accepted', turnId: first.turnId });
          const observations = (await antigravityObservations(fixture))
            .filter(entry => entry.texts.some(text => text.includes(STEER)));
          expect(observations).toHaveLength(1);
          assertCommitted(observations[0]!.rows, clientMessageId, STEER, true);
          expect(observations[0]!.rows.some(row => row.kind === 'run-ended')).toBe(false);
        } finally { held.release(); }
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        expect(assistantContents((await fixture.client.getMessages(chatId)).messages).join('')).toContain('Synthetic steered reply');
        environment.model.assertSettled();
      }, antigravityLedgerProbeOptions(environment));
    } finally { held.release(); environment.dispose(); }
  }, TIMEOUT_MS);

  test('keeps the established Antigravity source after another ACP start fails', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    const held = environment.model.scriptHeldTurn([geminiText('Synthetic surviving reply')]);
    environment.model.scriptTurn([geminiText('Synthetic reply on the reused source')]);
    try {
      await withIntegrationFixture('antigravity-ledger-failed-start', async (fixture) => {
        const chatId = fixture.newChatId();
        const rejected = fixture.newChatId();
        const path = await watchAntigravityLedger(fixture, chatId);
        const cursor = fixture.client.markEvents();
        const first = await fixture.client.startChat(scriptedAntigravityStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: FIRST,
        }));
        let source: string;
        try {
          await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not request the established turn');
          await antigravityAgentSessionId(fixture, chatId);
          const before = readScriptedLedgerRows(path);
          source = (await antigravityObservations(fixture)).find(entry => entry.method === 'session/prompt')!.source;
          const rejectedProject = join(fixture.executionDirs.project, 'rejected-source');
          await mkdir(rejectedProject);
          await writeFile(join(rejectedProject, 'agy-reject-start'), '');
          const start = scriptedAntigravityStartRequest({
            chatId: rejected, projectPath: rejectedProject, command: 'Synthetic rejected ACP start',
          });
          expect(await rejectionOf(fixture.client.startChat(start, 'refusedAntigravityStart'))).toMatchObject({ status: 500 });
          const failure = await fixture.client.waitForTurnTerminal(rejected, undefined, {
            afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
          });
          expect(failure).toMatchObject({ type: 'agent-run-failed', clientRequestId: start.clientRequestId });
          const rejectedSources = (await readFile(join(fixture.executionDirs.home, 'agy-rejected-sources'), 'utf8')).trim().split('\n');
          expect(rejectedSources.every(id => /^\d+$/.test(id))).toBe(true);
          expect(rejectedSources).not.toContain(source);
          expect(readScriptedLedgerRows(path)).toEqual(before);
        } finally { held.release(); }

        expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const resume = await fixture.client.runChat(scriptedAntigravityRunRequest({ chatId, command: RESUME }));
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, resume.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const resumed = (await antigravityObservations(fixture)).find(entry => entry.texts.some(text => text.includes(RESUME)));
        expect(resumed?.source).toBe(source);
        expect(assistantContents((await fixture.client.getMessages(chatId)).messages))
          .toEqual(['Synthetic surviving reply', 'Synthetic reply on the reused source']);
        environment.model.assertSettled();
      }, antigravityLedgerProbeOptions(environment));
    } finally { held.release(); environment.dispose(); }
  }, TIMEOUT_MS);

  test('commits trailing output from the real agy prompt after the core Stop terminal', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    const lateReply = 'Synthetic trailing reply to the stopped prompt';
    const nextReply = 'Synthetic reply to the next prompt';
    const held = environment.model.scriptHeldTurn([geminiText(lateReply)]);
    environment.model.scriptTurn([geminiText(nextReply)]);
    try {
      await withIntegrationFixture('antigravity-ledger-late-output', async (fixture) => {
        const { client, executionDirs } = fixture;
        const chatId = fixture.newChatId();
        const path = await watchAntigravityLedger(fixture, chatId);
        await waitForScriptedFixtureSettings(client);
        await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
          chatId, projectPath: executionDirs.project, command: FIRST,
        }));
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not request the interruptible turn');
        const suppressCancel = join(executionDirs.home, 'agy-suppress-cancel');
        await writeFile(suppressCancel, '');
        const cursor = client.markEvents();
        try {
          expect((await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome)
            .toBe('interrupt-requested');
          await client.waitForSessionStopped(chatId, { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
          const stopped = readScriptedLedgerRows(path);
          expect(stopped.map(row => row.kind)).toEqual(['user-input', 'session', 'run-ended']);
          expect(storedValue(stopped.at(-1)!)).toMatchObject({ origin: 'core', outcome: 'interrupted' });

          await antigravityObservation(fixture, 'cancel-suppressed', LIVE_TURN_TIMEOUT_MS);
          held.release();
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
              && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === lateReply),
            'late Antigravity output', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
          );
          const withLate = readScriptedLedgerRows(path);
          expect(withLate.slice(0, stopped.length)).toEqual(stopped);
          expect(withLate.slice(stopped.length).map(row => row.kind)).toEqual(['provider-row']);
          expect(storedValue(withLate.at(-1)!)).toMatchObject({ type: 'assistant-message', content: lateReply });
        } finally {
          await rm(suppressCancel, { force: true });
        }

        const next = await client.runChat(scriptedAntigravityRunRequest({ chatId, command: RESUME }));
        expectFinished((await client.waitForTurnTerminal(chatId, next.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const observed = (await antigravityObservations(fixture)).filter(entry => entry.method === 'session/prompt');
        expect(observed).toHaveLength(2);
        expect(observed[1]!.source).toBe(observed[0]!.source);
        const final = readScriptedLedgerRows(path);
        expect(final.map(row => row.kind)).toEqual([
          'user-input', 'session', 'run-ended', 'provider-row', 'user-input', 'provider-row', 'run-ended',
        ]);
        expect(storedValue(final.at(-2)!)).toMatchObject({ type: 'assistant-message', content: nextReply });
        environment.model.assertSettled();
      }, antigravityLedgerProbeOptions(environment));
    } finally { held.release(); environment.dispose(); }
  }, TIMEOUT_MS);

  test('keeps a real agy model failure and recovery off another active chat ledger', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    const healthyReply = 'Synthetic reply from the held chat';
    const failureText = 'Synthetic Gemini rejection';
    const recoveryReply = 'Synthetic reply from the recovered chat';
    const held = environment.model.scriptHeldTurn([geminiText(healthyReply)]);
    try {
      await withIntegrationFixture('antigravity-ledger-isolation', async (fixture) => {
        const { client, executionDirs } = fixture;
        const healthy = fixture.newChatId();
        const failing = fixture.newChatId();
        const healthyLedger = scriptedLedgerPath(fixture, healthy);
        const failingLedger = scriptedLedgerPath(fixture, failing);
        await waitForScriptedFixtureSettings(client);
        const cursor = client.markEvents();
        const first = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
          chatId: healthy, projectPath: executionDirs.project, command: FIRST,
        }));
        try {
          await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not request the held turn');
          await antigravityAgentSessionId(fixture, healthy);
          const healthyRows = readScriptedLedgerRows(healthyLedger);
          expect(healthyRows.map(row => row.kind)).toEqual(['user-input', 'session']);
          const failure = environment.model.scriptHeldTurn({ kind: 'http-error', status: 400, reason: 'INVALID_ARGUMENT', message: failureText });
          const other = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
            chatId: failing, projectPath: executionDirs.project, command: 'Synthetic input to the failing chat',
          }));
          failure.release();
          expect(await client.waitForTurnTerminal(failing, other.turnId, {
            afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
          })).toMatchObject({ type: 'agent-run-failed' });
          const failedRows = readScriptedLedgerRows(failingLedger);
          expect(failedRows.map(row => row.kind)).toEqual(['user-input', 'session', 'provider-row', 'run-ended']);
          expect(storedValue(failedRows[2]!)).toMatchObject({ type: 'error', content: expect.stringContaining(failureText) });
          expect(storedValue(failedRows[3]!)).toMatchObject({ outcome: 'failed', origin: 'provider' });
          expect(readScriptedLedgerRows(healthyLedger)).toEqual(healthyRows);

          environment.model.scriptTurn([geminiText(recoveryReply)]);
          const retry = await client.runChat(scriptedAntigravityRunRequest({ chatId: failing, command: RESUME }));
          expectFinished((await client.waitForTurnTerminal(failing, retry.turnId, {
            afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
          })).type);
          const recovered = readScriptedLedgerRows(failingLedger);
          expect(recovered.slice(0, failedRows.length)).toEqual(failedRows);
          expect(recovered.slice(failedRows.length).map(row => row.kind)).toEqual(['user-input', 'provider-row', 'run-ended']);
          expect(storedValue(recovered.at(-2)!)).toMatchObject({ type: 'assistant-message', content: recoveryReply });
          expect(readScriptedLedgerRows(healthyLedger)).toEqual(healthyRows);
        } finally { held.release(); }

        expectFinished((await client.waitForTurnTerminal(healthy, first.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        expect(assistantContents((await client.getMessages(healthy)).messages)).toEqual([healthyReply]);
        expect(assistantContents((await client.getMessages(failing)).messages)).toEqual([recoveryReply]);
        environment.model.assertSettled();
      }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: environment.prepareWorkspace });
    } finally { held.release(); environment.dispose(); }
  }, TIMEOUT_MS);

  test('commits the real agy wakeup output that arrives after its prompt settled', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    environment.model.scriptTurn([geminiFunctionCall('wakeup-call', 'schedule', {
      DurationSeconds: 2, Prompt: 'Check the result.', TimerCondition: '', IsDaemon: false, ExactTiming: false,
      CronExpression: '', MaxIterations: 0,
    })]);
    environment.model.scriptTurn([geminiText('Synthetic reply before the wakeup')]);
    // The wakeup asks the model two seconds after the prompt settles; its answer is held until the test releases it.
    const woken = environment.model.scriptHeldTurn([geminiText('Synthetic reply after the wakeup')]);
    try {
      await withIntegrationFixture('antigravity-ledger-wakeup', async (fixture) => {
        const { client, executionDirs } = fixture;
        const chatId = fixture.newChatId();
        const path = await watchAntigravityLedger(fixture, chatId);
        // The probe holds agy's wakeup output until the terminal row is committed.
        const held = join(executionDirs.home, 'agy-held-tool-update');
        await writeFile(held, 'wakeup-call');
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedAntigravityStartRequest({
          chatId, projectPath: executionDirs.project, command: FIRST, permissionMode: 'bypassPermissions',
        }));
        expectFinished((await client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const settled = readScriptedLedgerRows(path);
        expect(settled.map(row => row.kind)).toEqual(['user-input', 'session', 'provider-row', 'provider-row', 'run-ended']);
        expect(storedValue(settled[2]!)).toMatchObject({ type: 'schedule-tool-use', toolId: 'wakeup-call' });
        expect(storedValue(settled[3]!)).toMatchObject({ type: 'assistant-message', content: 'Synthetic reply before the wakeup' });
        expect(storedValue(settled[4]!)).toMatchObject({ origin: 'provider', outcome: 'finished' });
        await rm(held);

        await withTimeout(woken.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy never ran its scheduled wakeup');
        await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'tool-result' && message.toolId === 'wakeup-call'),
          'wakeup tool result', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        woken.release();
        await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'assistant-message'
              && message.content.includes('Synthetic reply after the wakeup')),
          'wakeup output', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        const final = readScriptedLedgerRows(path);
        expect(final.slice(0, settled.length)).toEqual(settled);
        expect(final.slice(settled.length).map(row => row.kind)).toEqual(['provider-row', 'provider-row']);
        expect(storedValue(final[settled.length]!)).toMatchObject({ type: 'tool-result', toolId: 'wakeup-call' });
        expect(storedValue(final.at(-1)!)).toMatchObject({
          type: 'assistant-message', content: expect.stringContaining('Synthetic reply after the wakeup'),
        });
        // The wakeup's updates reached Garcon after the terminal row was committed, and only the
        // first of them added a row before the second arrived.
        const late = (await antigravityAcpFrames(fixture)).filter(frame => frame.kind === 'update'
          && ['tool_call_update', 'agent_message_chunk'].includes(frame.update ?? '') && frame.rows.length >= settled.length);
        expect(late.length).toBeGreaterThanOrEqual(2);
        expect(late[0]!.update).toBe('tool_call_update');
        expect(late[0]!.rows).toEqual(settled);
        expect(late.at(-1)!.update).toBe('agent_message_chunk');
        expect(late.at(-1)!.rows.slice(0, settled.length)).toEqual(settled);
        expect(storedValue(late.at(-1)!.rows[settled.length]!)).toMatchObject({ type: 'tool-result', toolId: 'wakeup-call' });
        environment.model.assertSettled();
      }, antigravityLedgerProbeOptions(environment));
    } finally { woken.release(); environment.dispose(); }
  }, TIMEOUT_MS);

  test('ends a start interrupted before its session fact without a session row', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    environment.model.scriptTurn([geminiText('Synthetic fork source reply')]);
    environment.model.scriptTurn([geminiText('Synthetic reply to the next input')]);
    try {
      await withIntegrationFixture('antigravity-ledger-start-interrupted', async (fixture) => {
        const { client, executionDirs } = fixture;
        const sourceChatId = fixture.newChatId();
        const chatId = fixture.newChatId();
        const path = await watchAntigravityLedger(fixture, chatId);
        const sourceCursor = client.markEvents();
        const source = await client.startChat(scriptedAntigravityStartRequest({
          chatId: sourceChatId, projectPath: executionDirs.project, command: 'Synthetic fork source',
        }));
        expectFinished((await client.waitForTurnTerminal(sourceChatId, source.turnId, {
          afterIndex: sourceCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        // A fork-run hands the forked chat its first turn off the reply's lock. The probe holds the
        // wide prompt mid-write, so agy has a session Garcon has not been told about yet.
        const hold = join(executionDirs.home, 'agy-hold-prompt');
        await writeFile(hold, '');
        const cursor = client.markEvents();
        let stopped: ReturnType<typeof readScriptedLedgerRows> = [];
        try {
          const fork = await client.forkRunChat({
            sourceChatId, chatId, command: 'x'.repeat(600_000),
            clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
            permissionMode: 'default', thinkingMode: 'none', allowHandoffFork: true,
          });
          const writing = await antigravityObservation(fixture, 'prompt-writing', LIVE_TURN_TIMEOUT_MS);
          expect(writing.rows.map(row => row.kind)).toEqual(['user-input', 'provider-row', 'user-input', 'notice']);
          expect((await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome).toBe('interrupt-requested');
          expect(await client.waitForTurnTerminal(chatId, fork.turnId, {
            afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
          })).toMatchObject({ type: 'agent-run-finished', outcome: 'interrupted' });
          stopped = readScriptedLedgerRows(path);
          expect(stopped.map(row => row.kind)).toEqual(['user-input', 'provider-row', 'user-input', 'notice', 'run-ended']);
          expect(storedValue(stopped.at(-1)!)).toMatchObject({ origin: 'core', outcome: 'interrupted' });
        } finally { await rm(hold, { force: true }); }

        const next = await client.runChat(scriptedAntigravityRunRequest({ chatId, command: RESUME }));
        expectFinished((await client.waitForTurnTerminal(chatId, next.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        // The interrupted start published no session fact before or after the terminal. The next turn
        // opens a new session whose fact precedes its output.
        const final = readScriptedLedgerRows(path);
        expect(final.slice(0, stopped.length)).toEqual(stopped);
        expect(final.slice(stopped.length).map(row => row.kind)).toEqual(['user-input', 'session', 'provider-row', 'run-ended']);
        expect(await antigravityAgentSessionId(fixture, chatId))
          .toBe((storedValue(final[stopped.length + 1]!) as { agentSessionId: string }).agentSessionId);
        // The interrupted start never handed agy its prompt.
        expect((await antigravityObservations(fixture)).map(entry => entry.method)).toEqual([
          'source-start', 'initialize', 'session/new', 'session/prompt',
          'source-start', 'initialize', 'session/new', 'prompt-writing',
          'source-start', 'initialize', 'session/new', 'session/prompt',
        ]);
        environment.model.assertSettled();
      }, antigravityLedgerProbeOptions(environment));
    } finally { environment.dispose(); }
  }, TIMEOUT_MS);
});
