import { expect, test } from 'bun:test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { CommandAcceptedResponse, CompactCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatActivityUpdatedMessage } from '../../../contract/ws-events.js';
import {
  type CodexLedgerObservation, type CodexStoredRow, codexLedgerPath, codexRowValue as value, readCodexLedger, readCodexLedgerViewId,
} from '../../support/codex-ledger-probe.js';
import { withTimeout } from '../../support/deferred.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS, reloadFromNativeHistory, reloadUntilNativeContains } from '../../support/live-agent.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { waitForPersistedChat, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { type ScriptedCodexTestEnvironment, startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

const FIRST_INPUT = 'Synthetic initial Codex ledger input';
const RESUME_INPUT = 'Synthetic resumed Codex ledger input';
const STEER_INPUT = 'Synthetic Codex ledger steer';
const FIRST_REPLY = 'Synthetic initial Codex reply';
const RESUME_REPLY = 'Synthetic resumed Codex reply';
const STEER_REPLY = 'Synthetic Codex steer reply';
const COMMAND = 'printf %s synthetic-cts-tool';
const PROBE_MODULE = fileURLToPath(new URL('../../support/codex-ledger-probe.ts', import.meta.url));
const OCCURRENCE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function probe(environment: ScriptedCodexTestEnvironment) {
  const binary = environment.serverEnvironment.GARCON_CODEX_CLI;
  if (!binary) throw new Error('Scripted Codex did not resolve the pinned CLI.');
  let root = '';
  const options: IntegrationFixtureOptions = {
    serverEnvironment: environment.serverEnvironment,
    resolveServerEnvironment(directories) {
      root = join(directories.root, 'codex-ledger-probe');
      return { GARCON_CODEX_CLI: join(root, 'codex') };
    },
    async prepareWorkspace(directories) {
      await environment.prepareWorkspace(directories);
      await mkdir(root);
      await writeFile(join(root, 'codex'), [
        `#!${process.execPath}`,
        `import { runCodexLedgerProbe } from ${JSON.stringify(PROBE_MODULE)};`,
        `process.exit(await runCodexLedgerProbe(${JSON.stringify(binary)}, ${JSON.stringify(root)}));`,
        '',
      ].join('\n'), { mode: 0o700 });
    },
  };
  return {
    options,
    setLedger(path: string) {
      return writeFile(join(root, 'ledger-address'), path);
    },
    async failNextAppServerStart() {
      const home = join(root, 'invalid-codex-home');
      await mkdir(home);
      await writeFile(join(home, 'config.toml'), 'synthetic_invalid_toml = [\n');
      await writeFile(join(root, 'fail-next-app-server'), home);
    },
    async observed(): Promise<CodexLedgerObservation[]> {
      return (await readFile(join(root, 'ledger-observations.jsonl'), 'utf8'))
        .trim().split('\n').map(line => JSON.parse(line) as CodexLedgerObservation);
    },
  };
}

function assertCommittedInput(rows: CodexStoredRow[], id: string, content: string, steer: boolean): CodexStoredRow {
  const matches = rows.filter(row => row.clientMessageId === id);
  expect(matches).toHaveLength(1);
  expect(matches[0]!.kind).toBe('user-input');
  expect(value(matches[0]!)).toMatchObject({
    clientMessageId: id, message: { type: 'user-message', content }, steer,
  });
  return matches[0]!;
}

test('[TLV5-L04.01-CODEX-SCRIPTED-01] [TLV5-L05.01-CODEX-SCRIPTED-01] [TLV5-L06.02-CODEX-SCRIPTED-01] commits Codex input before dispatch and orders session, tool, reply, and terminal rows', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const tap = probe(environment);
  try {
    const initial = environment.model.scriptHeldTurn([codexExecCommandCall('cts_tool', COMMAND)]);
    environment.model.scriptTurn([codexAssistantMessage(FIRST_REPLY)]);
    environment.model.scriptTurn([codexAssistantMessage(RESUME_REPLY)]);
    await withIntegrationFixture('codex-ledger-start', async (fixture) => {
      const chatId = fixture.newChatId();
      const path = codexLedgerPath(fixture.dirs.workspace, chatId);
      await tap.setLedger(path);
      const start = liveCodexStartRequest({
        chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT, permissionMode: 'bypassPermissions',
      });
      const firstCursor = fixture.client.markEvents();
      const first = await startAndObserveStartupPreferences(fixture.client, start);
      initial.release();
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId!, {
        afterIndex: firstCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const firstRows = readCodexLedger(path);
      const sessions = firstRows.filter(row => row.kind === 'session');
      const providerRows = firstRows.filter(row => row.kind === 'provider-row');
      expect(sessions).toHaveLength(1);
      expect(providerRows.map(row => value(row).type)).toEqual(['bash-tool-use', 'tool-result', 'assistant-message']);
      expect(value(providerRows[0]!)).toMatchObject({ command: COMMAND });
      expect(value(providerRows[1]!)).toMatchObject({ toolId: value(providerRows[0]!).toolId, isError: false });
      expect(value(providerRows[2]!)).toMatchObject({ content: FIRST_REPLY });
      expect(sessions[0]!.ordinal).toBeLessThan(providerRows[0]!.ordinal);
      expect(firstRows.at(-1)?.kind).toBe('run-ended');

      const resume = liveCodexRunRequest({ chatId, command: RESUME_INPUT, permissionMode: 'bypassPermissions' });
      const resumeCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(resume);
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, second.turnId!, {
        afterIndex: resumeCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const observations = await tap.observed();
      const providerStarts = observations.filter(entry => entry.method === 'turn/start');
      expect(providerStarts).toHaveLength(2);
      assertCommittedInput(providerStarts[0]!.rows, start.clientMessageId, FIRST_INPUT, false);
      assertCommittedInput(providerStarts[1]!.rows, resume.clientMessageId, RESUME_INPUT, false);
      const nativeStart = observations.find(entry => entry.method === 'thread/start');
      expect(nativeStart).toBeDefined();
      assertCommittedInput(nativeStart!.rows, start.clientMessageId, FIRST_INPUT, false);
      const final = readCodexLedger(path);
      expect(final.slice(0, firstRows.length)).toEqual(firstRows);
      expect(final.filter(row => row.kind === 'session')).toEqual(sessions);
      const resumed = final.slice(firstRows.length);
      expect(resumed.map(row => row.kind)).toEqual(['user-input', 'provider-row', 'run-ended']);
      expect(value(resumed[1]!)).toMatchObject({ content: RESUME_REPLY });
      environment.model.assertSettled();
    }, tap.options);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-A01-CODEX-SCRIPTED-01] restores accepted input without inventing held Codex output after a crash', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const held = environment.model.scriptHeldStreamTurn([codexAssistantMessage(FIRST_REPLY)]);
  try {
    await withIntegrationFixture('codex-ledger-crash', async (fixture) => {
      const chatId = fixture.newChatId();
      const path = codexLedgerPath(fixture.dirs.workspace, chatId);
      const start = liveCodexStartRequest({ chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT });
      await startAndObserveStartupPreferences(fixture.client, start);
      await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'The pinned Codex stream was not held.');
      await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'codex' });
      const before = readCodexLedger(path);
      assertCommittedInput(before, start.clientMessageId, FIRST_INPUT, false);
      expect(before.map(row => row.kind)).toEqual(['user-input', 'session']);

      await fixture.crashAndRestartGarcon();
      const restored = await fixture.client.getMessages(chatId);
      expect(restored.messages.map(entry => entry.message)).toMatchObject([
        { type: 'user-message', content: FIRST_INPUT },
      ]);
      expect(readCodexLedger(path)).toEqual(before);
      expect((await fixture.client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
    }, environment);
  } finally {
    held.release();
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-L10.02-CODEX-SCRIPTED-01] reloads only the bound Codex thread without duplicating the frozen prefix', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const tap = probe(environment);
  try {
    await withIntegrationFixture('codex-ledger-frozen-prefix', async (fixture) => {
      const chatId = fixture.newChatId();
      const ledger = codexLedgerPath(fixture.dirs.workspace, chatId);
      await tap.setLedger(ledger);
      const sourceCursor = fixture.client.markEvents();
      const sourceInput = 'Synthetic frozen prefix input';
      const sourceOutput = fixture.fakeProviders.openAi.holdNext({ lastUserText: sourceInput });
      const source = await startAndObserveStartupPreferences(fixture.client, fixture.client.directStartRequest({
        chatId, projectPath: fixture.dirs.project, content: sourceInput, agent: fixture.directAgents.openAi,
      }));
      sourceOutput.releaseEcho();
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, source.turnId!, {
        afterIndex: sourceCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const sourceMessages = (await fixture.client.getMessages(chatId)).messages.map(entry => entry.message);
      expect(sourceMessages.map(message => message.type)).toEqual(['user-message', 'assistant-message']);
      const oldChat = (await fixture.client.listChats()).sessions.find(entry => entry.id === chatId);
      if (!oldChat) throw new Error('The source chat did not survive its first turn.');
      const selection = liveCodexStartRequest({
        chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT,
      });
      const { agentId, model, permissionMode, thinkingMode, agentSettings } = selection;

      environment.model.scriptTurn([codexAssistantMessage(FIRST_REPLY)]);
      const cursor = fixture.client.markEvents();
      const handoff = await fixture.client.runChat({
        chatId, command: FIRST_INPUT, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: oldChat.agentOwnershipEpoch,
          target: { agentId, model, permissionMode, thinkingMode, agentSettings },
        },
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, handoff.turnId!, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const native = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'codex' });
      const before = await fixture.client.getMessages(chatId);
      const committed = readCodexLedger(ledger);
      const boundary = committed.findIndex(row => row.kind === 'agent-switch');
      expect(boundary).toBeGreaterThan(0);
      const frozenFacts = committed.slice(0, boundary + 1)
        .filter(row => row.kind === 'user-input' || row.kind === 'provider-row' || row.kind === 'agent-switch')
        .map(({ kind, payloadJson }) => ({ kind, payloadJson }));
      expect(frozenFacts.map(row => row.kind)).toEqual(['user-input', 'provider-row', 'agent-switch']);
      const observedBefore = (await tap.observed()).length;
      const reloadCursor = fixture.client.markEvents();
      await reloadUntilNativeContains(fixture, chatId, FIRST_REPLY);
      const replacementIndex = fixture.client.events().findLastIndex((event, index) =>
        index >= reloadCursor && event.type === 'chat-transcript-replaced' && event.chatId === chatId);
      expect(replacementIndex).toBeGreaterThanOrEqual(reloadCursor);
      // The replacement publishes activity again when its outcome repair settles.
      await fixture.client.waitForEventCount(
        (event): event is ChatActivityUpdatedMessage => event.type === 'chat-activity-updated'
          && event.chatId === chatId && event.activityStatus === null,
        2,
        `replacement activity and outcome repair for ${chatId}`,
        { afterIndex: replacementIndex + 1 },
      );
      await reloadFromNativeHistory(fixture, chatId);
      const after = await fixture.client.getMessages(chatId);
      expect(after.transcriptViewId).not.toBe(before.transcriptViewId);
      const reloaded = after.messages.map(entry => entry.message);
      expect(reloaded.slice(0, sourceMessages.length)).toEqual(sourceMessages);
      expect(reloaded.slice(sourceMessages.length)).toMatchObject([
        { type: 'agent-switch' }, { type: 'user-message', content: FIRST_INPUT },
        { type: 'assistant-message', content: FIRST_REPLY },
      ]);
      const replaced = readCodexLedger(ledger);
      expect(replaced.slice(0, frozenFacts.length).map(({ kind, payloadJson }) => ({ kind, payloadJson })))
        .toEqual(frozenFacts);
      expect(replaced.map(({ ordinal }) => ordinal)).toEqual(replaced.map((_, index) => index + 1));
      expect(replaced.filter(row => row.kind === 'session').map(row => value(row).agentSessionId))
        .toEqual([native.agentSessionId]);
      const imports = (await tap.observed()).slice(observedBefore).filter(entry => entry.method === 'thread/turns/list');
      expect(imports.length).toBeGreaterThan(0);
      expect(new Set(imports.map(entry => entry.threadId))).toEqual(new Set([native.agentSessionId]));
      expect(environment.model.requests()).toHaveLength(1);
      environment.model.assertSettled();
    }, tap.options);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-PREAMBLE.03-CODEX-SCRIPTED-01] [TLV5-PREAMBLE.04-CODEX-SCRIPTED-01] applies selected preambles once and restores the receipt on native Reload', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  try {
    await withIntegrationFixture('codex-ledger-preamble', async (fixture) => {
      const chatId = fixture.newChatId();
      const catalogPath = '/api/v1/preambles';
      let catalog = await fixture.client.get<PreamblesSnapshot>(catalogPath);
      const definitions = [
        { title: 'Synthetic first', content: 'Synthetic first preamble for {{chat_id}}' },
        { title: 'Synthetic second', content: 'Synthetic second preamble for {{chat_id}}' },
      ].map(definition => ({ ...definition, enabled: false, scope: { type: 'global' as const } }));
      for (const preamble of definitions) {
        catalog = (await fixture.client.post<PreamblesMutationResponse>(catalogPath, {
          expectedRevision: catalog.revision, preamble,
        })).snapshot;
      }
      const selectors = definitions.map(definition => {
        const result = catalog.preambles.find(preamble => preamble.title === definition.title);
        if (!result) throw new Error(`Preamble ${definition.title} was not created.`);
        return result.id;
      }).reverse();

      const blocked = liveCodexStartRequest({ chatId, projectPath: fixture.dirs.project, command: '/synthetic-preamble-command' });
      expect(await rejectionOf(fixture.client.startChat({ ...blocked, orderedPreambleIds: selectors })))
        .toMatchObject({ status: 422, body: { errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED' } });
      expect((await fixture.client.getMessages(chatId)).messages).toEqual([]);
      expect(environment.model.requests()).toEqual([]);
      const pending = () => waitForPersistedChat({
        directories: fixture.dirs, chatId, timeoutMessage: 'Codex did not retain the opening preamble boundary.',
        select: entry => entry.pendingPreambleBoundary ?? null,
      });
      const boundary = await pending();
      expect(await rejectionOf(fixture.client.runChat(liveCodexRunRequest({ chatId, command: blocked.command }))))
        .toMatchObject({ status: 422, body: { errorCode: 'PREAMBLE_SLASH_COMMAND_BLOCKED' } });
      expect(await pending()).toEqual(boundary);

      const secondUpdated = { ...definitions[1]!, content: 'Synthetic updated preamble for {{chat_id}}' };
      await fixture.client.put<PreamblesMutationResponse>(catalogPath, {
        expectedRevision: catalog.revision, id: selectors[0], preamble: secondUpdated,
      });
      const expected = [secondUpdated, definitions[0]!].map(definition => definition.content.replace('{{chat_id}}', chatId));
      environment.model.scriptTurn(request => {
        expect(request.lastUserText).toBe(`<garcon-preambles version="1">\n${expected.join('\n\n')}\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ${FIRST_INPUT}`);
        return [codexAssistantMessage(FIRST_REPLY)];
      });
      const cursor = fixture.client.markEvents();
      const run = await fixture.client.runChat(liveCodexRunRequest({ chatId, command: FIRST_INPUT }));
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, run.turnId!, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const before = await fixture.client.getMessages(chatId);
      const display = before.messages.map(entry => entry.message);
      expect(display).toMatchObject([
        { type: 'transcript-notice', detail: { type: 'preamble-application', preambles: [
          { title: definitions[1]!.title }, { title: definitions[0]!.title },
        ] } },
        { type: 'user-message', content: FIRST_INPUT },
        { type: 'assistant-message', content: FIRST_REPLY },
      ]);
      for (const content of expected) expect(JSON.stringify(display)).not.toContain(content);
      await reloadUntilNativeContains(fixture, chatId, FIRST_REPLY);
      const after = await fixture.client.getMessages(chatId);
      expect(after.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(after.messages.map(entry => entry.message.type)).toEqual(display.map(message => message.type));
      expect(after.messages.map(entry => entry.message)).toMatchObject([
        { type: 'transcript-notice', detail: { type: 'preamble-application', preambles: [
          { title: definitions[1]!.title }, { title: definitions[0]!.title },
        ] } },
        { type: 'user-message', content: FIRST_INPUT },
        { type: 'assistant-message', content: FIRST_REPLY },
      ]);
      for (const content of expected) expect(JSON.stringify(after)).not.toContain(content);
      expect(environment.model.requests()).toHaveLength(1);
      environment.model.assertSettled();
    }, environment);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-L04.02-CODEX-SCRIPTED-01] commits exact steer input before delivering it to Codex', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const tap = probe(environment);
  const initial = environment.model.scriptHeldTurn([codexExecCommandCall('cts_tool', COMMAND)]);
  const firstHeld = environment.model.scriptHeldStreamTurn([codexAssistantMessage(FIRST_REPLY)]);
  const steerHeld = environment.model.scriptHeldTurn([codexAssistantMessage(STEER_REPLY)]);
  try {
    await withIntegrationFixture('codex-ledger-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      const path = codexLedgerPath(fixture.dirs.workspace, chatId);
      await tap.setLedger(path);
      const cursor = fixture.client.markEvents();
      try {
        const first = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
          chatId, projectPath: fixture.dirs.project, command: FIRST_INPUT, permissionMode: 'bypassPermissions',
        }));
        initial.release();
        await withTimeout(firstHeld.requested, LIVE_TURN_TIMEOUT_MS, () => 'Codex did not request the held response.');
        const request = {
          chatId, clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(), content: STEER_INPUT,
        };
        expect(await fixture.client.steer(request)).toMatchObject({ status: 'accepted', turnId: first.turnId });
        const steers = (await tap.observed()).filter(entry => entry.method === 'turn/steer');
        expect(steers).toHaveLength(1);
        assertCommittedInput(steers[0]!.rows, request.clientMessageId, STEER_INPUT, true);
        expect(steers[0]!.rows.some(row => row.kind === 'run-ended')).toBe(false);
        await withTimeout(steerHeld.requested, LIVE_TURN_TIMEOUT_MS, () => 'Codex did not request the steered response.');
        firstHeld.release();
        steerHeld.release();
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const final = readCodexLedger(path);
        const input = assertCommittedInput(final, request.clientMessageId, STEER_INPUT, true);
        expect(final.filter(row => row.kind === 'run-ended')).toHaveLength(1);
        const responses = final.filter(row => row.ordinal > input.ordinal && row.kind === 'provider-row'
          && value(row).type === 'assistant-message');
        expect(responses).toHaveLength(1);
        const page = await fixture.client.getMessages(chatId);
        const address = { chatId, transcriptViewId: readCodexLedgerViewId(path), ordinal: responses[0]!.ordinal };
        expect(page.chatId).toBe(address.chatId);
        expect(page.transcriptViewId).toBe(address.transcriptViewId);
        const served = page.messages.filter(row => row.ordinal === address.ordinal);
        expect(served).toMatchObject([{ message: { type: 'assistant-message', content: STEER_REPLY } }]);
        expect(value(responses[0]!)).toMatchObject({ type: 'assistant-message', content: STEER_REPLY });
        expect(fixture.client.eventsSince(cursor).flatMap(event =>
          event.type === 'chat-messages' && event.chatId === address.chatId
            ? event.messages.filter(row => row.ordinal > input.ordinal && row.message.type === 'assistant-message')
              .map(row => ({ chatId: event.chatId, transcriptViewId: event.transcriptViewId, ...row }))
            : [],
        )).toEqual([{ ...address, message: served[0]!.message }]);
        environment.model.assertSettled();
      } finally {
        firstHeld.release();
        steerHeld.release();
      }
    }, tap.options);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-L11.03-CODEX-SCRIPTED-01] commits a Codex error only to its owning operation while another chat stays live', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const held = environment.model.scriptHeldTurn([codexAssistantMessage(FIRST_REPLY)]);
  const failure = 'Synthetic Codex deployment is unavailable.';
  const failedOutput = environment.model.scriptHeldTurn({ kind: 'stream-error', code: 'model_not_found', message: failure });
  environment.model.scriptTurn([codexAssistantMessage(RESUME_REPLY)]);
  environment.model.scriptTurn([codexAssistantMessage('Synthetic Codex compaction summary')]);
  try {
    await withIntegrationFixture('codex-ledger-cross-chat', async (fixture) => {
      const activeId = fixture.newChatId();
      const failedId = fixture.newChatId();
      const activePath = codexLedgerPath(fixture.dirs.workspace, activeId);
      const failedPath = codexLedgerPath(fixture.dirs.workspace, failedId);
      const cursor = fixture.client.markEvents();
      const active = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
        chatId: activeId, projectPath: fixture.dirs.project, command: FIRST_INPUT,
      }));
      try {
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'The first Codex chat did not reach the model.');
        const activeRows = readCodexLedger(activePath);
        expect(activeRows.some(row => row.kind === 'run-ended')).toBe(false);
        const failed = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
          chatId: failedId, projectPath: fixture.dirs.project, command: 'Synthetic failing Codex input',
        }));
        failedOutput.release();
        const terminal = await fixture.client.waitForTurnTerminal(failedId, failed.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(terminal).toMatchObject({ type: 'agent-run-failed', error: failure });
        expect(readCodexLedger(activePath)).toEqual(activeRows);
        const failedRows = readCodexLedger(failedPath);
        const errors = failedRows.filter(row => row.kind === 'provider-row' && value(row).type === 'error');
        const failures = failedRows.filter(row => row.kind === 'run-ended');
        expect(errors).toHaveLength(1);
        expect(failures).toHaveLength(1);
        expect(value(errors[0]!)).toMatchObject({ content: failure });
        expect(value(failures[0]!)).toMatchObject({ outcome: 'failed', origin: 'provider' });
        expect(errors[0]!.ordinal).toBeLessThan(failures[0]!.ordinal);

        const recovered = await fixture.client.runChat(liveCodexRunRequest({ chatId: failedId, command: RESUME_INPUT }));
        expectFinished((await fixture.client.waitForTurnTerminal(failedId, recovered.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        expect(readCodexLedger(activePath)).toEqual(activeRows);

        const beforeCompact = readCodexLedger(failedPath);
        const compact = await fixture.client.post<CommandAcceptedResponse>('/api/v1/chats/compact', {
          chatId: failedId, clientRequestId: crypto.randomUUID(),
        } satisfies CompactCommandRequest);
        expectFinished((await fixture.client.waitForTurnTerminal(failedId, compact.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const compacted = readCodexLedger(failedPath);
        expect(compacted.slice(0, beforeCompact.length)).toEqual(beforeCompact);
        const compactRows = compacted.slice(beforeCompact.length);
        expect(compactRows.map(row => row.kind)).toEqual(['provider-row', 'run-ended']);
        expect(value(compactRows[0]!)).toMatchObject({ type: 'compaction', trigger: 'manual' });
        expect(value(compactRows[1]!)).toMatchObject({ outcome: 'finished' });
        expect(readCodexLedger(activePath)).toEqual(activeRows);

        held.release();
        expectFinished((await fixture.client.waitForTurnTerminal(activeId, active.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const final = readCodexLedger(activePath);
        expect(final.slice(0, activeRows.length)).toEqual(activeRows);
        expect(final.filter(row => row.kind === 'provider-row').map(row => value(row).content)).toEqual([FIRST_REPLY]);
        expect(beforeCompact.filter(row => row.kind === 'provider-row').map(row => value(row).content))
          .toEqual([failure, RESUME_REPLY]);
        environment.model.assertSettled();
      } finally {
        held.release();
      }
    }, environment);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-L07.07-CODEX-SCRIPTED-01] keeps the established Codex source when another native start fails', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const tap = probe(environment);
  const held = environment.model.scriptHeldTurn([codexAssistantMessage(FIRST_REPLY)]);
  environment.model.scriptTurn([codexAssistantMessage(RESUME_REPLY)]);
  try {
    await withIntegrationFixture('codex-ledger-failed-start', async (fixture) => {
      const established = fixture.newChatId();
      const candidate = fixture.newChatId();
      const path = codexLedgerPath(fixture.dirs.workspace, established);
      await tap.setLedger(path);
      const cursor = fixture.client.markEvents();
      try {
        const first = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
          chatId: established, projectPath: fixture.dirs.project, command: FIRST_INPUT,
        }));
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'The established Codex source did not reach its model.');
        const before = readCodexLedger(path);
        const entered = await tap.observed();
        const source = entered.find(entry => entry.method === 'turn/start');
        if (!source) throw new Error('The original app-server did not start its turn.');

        await tap.failNextAppServerStart();
        expect(await rejectionOf(fixture.client.startChat(liveCodexStartRequest({
          chatId: candidate, projectPath: fixture.dirs.project, command: 'Synthetic start with invalid native configuration',
        }), 'refusedCodexStart'))).toMatchObject({ status: 500, body: { errorCode: 'INTERNAL_ERROR' } });
        expect(await fixture.client.waitForTurnTerminal(candidate, undefined, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('failed to load configuration') });
        const attempted = (await tap.observed()).slice(entered.length);
        expect(attempted.some(entry => entry.method === 'process/spawn' && entry.pid !== source.pid)).toBe(true);
        expect(attempted.some(entry => entry.method === 'turn/start')).toBe(false);
        expect(environment.model.requests()).toHaveLength(1);
        expect(readCodexLedger(path)).toEqual(before);

        held.release();
        expectFinished((await fixture.client.waitForTurnTerminal(established, first.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const resumed = await fixture.client.runChat(liveCodexRunRequest({ chatId: established, command: RESUME_INPUT }));
        expectFinished((await fixture.client.waitForTurnTerminal(established, resumed.turnId!, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type);
        const starts = (await tap.observed()).filter(entry => entry.method === 'turn/start');
        expect(starts.map(entry => entry.pid)).toEqual([source.pid, source.pid]);
        expect(readCodexLedger(path).filter(row => row.kind === 'provider-row').map(row => value(row).content))
          .toEqual([FIRST_REPLY, RESUME_REPLY]);
        environment.model.assertSettled();
      } finally {
        held.release();
      }
    }, tap.options);
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-PERM.01-CODEX-SCRIPTED-02] [TLV5-PERM.02-CODEX-SCRIPTED-01] [TLV5-PERM.04-CODEX-SCRIPTED-02] [TLV5-PERM.06-CODEX-SCRIPTED-01] fences distinct permission occurrences from real Codex clients', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const serverEnvironment = { ...environment.serverEnvironment };
  const protocol = createLiveCodexProtocolProbe(serverEnvironment);
  try {
    const labels = ['first', 'second', 'stopped', 'skipped'] as const;
    const releaseInitialApproval = new Map<(typeof labels)[number], () => void>();
    for (const label of labels) {
      const prompt = `Synthetic ${label} Codex approval`;
      const approval = environment.model.scriptHeldTurnMatching(`${label} native approval`, request => request.lastUserText === prompt, [{
        type: 'function_call', name: 'request_user_input', call_id: `cts_${label}_approval`,
        arguments: JSON.stringify({ questions: [{
          id: 'mode', header: 'Mode', question: `Which mode for ${label}?`,
          options: [
            { label: 'Fast', description: 'Quick path' },
            { label: 'Careful', description: 'Detailed path' },
          ],
        }] }),
      }]);
      releaseInitialApproval.set(label, approval.release);
      if (label === 'stopped') continue;
      environment.model.scriptTurnMatching(`${label} approval response`, request => request.lastUserText === prompt, request => {
        expect(request.functionCallOutputs).toContainEqual({
          callId: `cts_${label}_approval`,
          output: JSON.stringify({
            answers: label === 'skipped' ? {} : { mode: { answers: [label === 'first' ? 'Fast' : 'Careful'] } },
          }),
        });
        return [codexAssistantMessage(`Synthetic ${label} approval settled`)];
      });
    }

    await withIntegrationFixture('codex-ledger-approvals', async (fixture) => {
      async function openApproval(label: 'first' | 'second' | 'stopped' | 'skipped') {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await startAndObserveStartupPreferences(fixture.client, liveCodexStartRequest({
          chatId, projectPath: fixture.dirs.project, command: `Synthetic ${label} Codex approval`,
        }));
        releaseInitialApproval.get(label)!();
        const permission = await fixture.client.waitForTransientPermission(chatId, () => true, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        const serverInstanceId = (await fixture.client.getChatSnapshot(chatId, 0)).transientFeed.serverInstanceId;
        return { chatId, cursor, turn, permission, control: {
          serverInstanceId, chatId, runId: permission.runId, permissionOccurrenceId: permission.permissionOccurrenceId,
        } };
      }

      const first = await openApproval('first');
      const second = await openApproval('second');
      const distinct = [first, second].map(entry => entry.permission.permissionOccurrenceId);
      expect(distinct[0]).toMatch(OCCURRENCE_UUID);
      expect(distinct[1]).toMatch(OCCURRENCE_UUID);
      expect(distinct[0]).not.toBe(distinct[1]);
      const decision = (entry: typeof first, option: 'option-0' | 'option-1') => ({
        clientRequestId: crypto.randomUUID(), chatId: entry.chatId,
        permissionOccurrenceId: entry.permission.permissionOccurrenceId,
        allow: true, alwaysAllow: false, control: entry.control,
        response: {
          type: 'ask-user-question-response' as const, outcome: 'answered' as const,
          answers: [{ questionId: 'mode', selectedOptionIds: [option] }],
        },
      });

      const stale = decision(first, 'option-1');
      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        ...stale, control: { ...stale.control, runId: second.permission.runId },
      }))).toMatchObject({ status: 409, body: { errorCode: 'PERMISSION_NOT_ACTIONABLE' } });
      expect((await fixture.client.getChatSnapshot(first.chatId, 0)).transientFeed.rows).toEqual([first.permission]);
      expect(environment.model.requests()).toHaveLength(2);

      expect(await fixture.client.sendPermissionDecision(decision(first, 'option-0'))).toMatchObject({ status: 'accepted' });
      expectFinished((await fixture.client.waitForTurnTerminal(first.chatId, first.turn.turnId!, {
        afterIndex: first.cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const secondPath = codexLedgerPath(fixture.dirs.workspace, second.chatId);
      const secondBefore = readCodexLedger(secondPath);
      expect(await rejectionOf(fixture.client.sendPermissionDecision(decision(first, 'option-0'))))
        .toMatchObject({ status: 409, body: { errorCode: 'PERMISSION_NOT_ACTIONABLE' } });
      expect(readCodexLedger(secondPath)).toEqual(secondBefore);
      expect((await fixture.client.getChatSnapshot(second.chatId, 0)).transientFeed.rows).toEqual([second.permission]);
      expect(environment.model.requests()).toHaveLength(3);

      const stopped = await openApproval('stopped');
      expect((await fixture.client.stopChat({
        chatId: stopped.chatId, clientRequestId: crypto.randomUUID(),
      })).outcome).toBe('interrupt-requested');
      await fixture.client.waitForEvent(
        (event): event is Extract<typeof event, { type: 'chat-messages' }> =>
          event.type === 'chat-messages' && event.chatId === stopped.chatId && event.messages.some(({ message }) =>
            (message.type === 'permission-cancelled' || message.type === 'permission-expired')
              && message.permissionOccurrenceId === stopped.permission.permissionOccurrenceId),
        'terminal lifecycle for the stopped Codex occurrence', { afterIndex: stopped.cursor, timeoutMs: 10_000 },
      );
      const stoppedRows = readCodexLedger(codexLedgerPath(fixture.dirs.workspace, stopped.chatId));
      const late = stoppedRows.filter(row => row.kind === 'permission-cancelled' || row.kind === 'permission-expired');
      expect(late.map(row => value(row).incarnation)).toEqual([stopped.permission.permissionOccurrenceId]);
      expect(late[0]!.ordinal).toBeGreaterThan(stoppedRows.find(row => row.kind === 'run-ended')!.ordinal);
      expect(readCodexLedger(secondPath)).toEqual(secondBefore);
      expect((await fixture.client.getChatSnapshot(second.chatId, 0)).transientFeed.rows).toEqual([second.permission]);

      expect(await fixture.client.sendPermissionDecision(decision(second, 'option-1'))).toMatchObject({ status: 'accepted' });
      expectFinished((await fixture.client.waitForTurnTerminal(second.chatId, second.turn.turnId!, {
        afterIndex: second.cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      const skipped = await openApproval('skipped');
      const skippedResponse = { type: 'ask-user-question-response', outcome: 'skipped' } as const;
      expect(await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId: skipped.chatId,
        permissionOccurrenceId: skipped.permission.permissionOccurrenceId,
        control: skipped.control,
        allow: false,
        alwaysAllow: false,
        response: skippedResponse,
      })).toMatchObject({ status: 'accepted' });
      expectFinished((await fixture.client.waitForTurnTerminal(skipped.chatId, skipped.turn.turnId!, {
        afterIndex: skipped.cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      expect((await fixture.client.getChatSnapshot(skipped.chatId, 0)).transientFeed.rows).toEqual([]);
      const skippedPage = await fixture.client.getMessages(skipped.chatId);
      const skippedLifecycle = skippedPage.messages.filter(({ message }) => message.type.startsWith('permission-'));
      expect(skippedLifecycle).toHaveLength(2);
      expect(skippedLifecycle.map(row => row.message)).toMatchObject([
        { type: 'permission-request', permissionOccurrenceId: skipped.permission.permissionOccurrenceId },
        {
          type: 'permission-resolved', permissionOccurrenceId: skipped.permission.permissionOccurrenceId,
          allowed: false, questionResponse: skippedResponse,
        },
      ]);
      const skippedLive = fixture.client.eventsSince(skipped.cursor).flatMap(event =>
        event.type === 'chat-messages' && event.chatId === skipped.chatId
          ? event.messages.filter(({ message }) => message.type === 'permission-resolved').map(({ ordinal }) =>
            ({ view: event.transcriptViewId, ordinal }))
          : [],
      );
      expect(skippedLive).toEqual([{ view: skippedPage.transcriptViewId, ordinal: skippedLifecycle[1]!.ordinal }]);

      const approvals = await protocol.readApprovalRequestDetails();
      expect(approvals.map(entry => entry.method)).toEqual([
        'item/tool/requestUserInput', 'item/tool/requestUserInput', 'item/tool/requestUserInput',
        'item/tool/requestUserInput',
      ]);
      expect(new Set(approvals.map(entry => entry.appServerPid)).size).toBe(4);
      expect(new Set(approvals.map(entry => entry.requestIdDigest)).size).toBe(1);
      for (const entry of [first, second]) {
        const rows = (await fixture.client.getMessages(entry.chatId)).messages.map(item => item.message);
        const requested = rows.filter(message => message.type === 'permission-request');
        const resolved = rows.filter(message => message.type === 'permission-resolved');
        expect(requested.map(row => row.permissionOccurrenceId)).toEqual([entry.permission.permissionOccurrenceId]);
        expect(resolved.map(row => row.permissionOccurrenceId)).toEqual([entry.permission.permissionOccurrenceId]);
      }
      environment.model.assertSettled();
    }, {
      serverEnvironment,
      async prepareWorkspace(directories) {
        await environment.prepareWorkspace(directories);
        await protocol.prepareWorkspace(directories);
      },
    });
  } finally {
    await environment.dispose();
  }
}, 120_000);
