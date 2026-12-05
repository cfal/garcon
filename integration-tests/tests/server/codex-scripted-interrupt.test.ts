import type { ServerWsMessage } from '../../../contract/ws-events.js';
import { access, appendFile, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { assistantContents, messagesOfType } from '../../support/chat-assertions.js';
import { codexLedgerPath, codexRowValue, readCodexLedger } from '../../support/codex-ledger-probe.js';
import {
  codexAssistantMessage,
  codexCodeModeCall,
  codexExecCommandCall,
} from '../../support/fake-codex-model.js';
import {
  type IntegrationDirectories,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  expectStoppedTurnEventOrder,
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveCodexRunRequest,
  liveCodexStartRequest,
} from '../../support/live-codex.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';

describe('scripted Codex interrupt lifecycle', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment({ toolMode: 'code_mode' });
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test('stops an active command and preserves later delivery', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const recoveryReply = marker('RECOVERY_REPLY');
    const stoppedPrompt = marker('STOPPED_PROMPT');
    const recoveryPrompt = marker('RECOVERY_PROMPT');
    const startedFile = '.codex-scripted-stop-started';
    const nativeOnlyTool = marker('NATIVE_ONLY_TOOL');
    const command = `touch ${startedFile} && sleep 30`;
    testEnvironment.model.scriptTurn([codexExecCommandCall('call_stopped', command)]);

    await withIntegrationFixture('codex-scripted-interrupt', async (fixture) => {
      const chatId = fixture.newChatId();
      const active = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: stoppedPrompt,
        permissionMode: 'bypassPermissions',
      }));
      if (!active.turnId) throw new Error('Codex start response omitted its turn id.');
      await waitForFile(join(fixture.dirs.project, startedFile));
      const nativePath = await waitForNativeSessionPath(fixture.dirs, chatId);
      const beforeNativeWrite = await fixture.client.getMessages(chatId);
      const nativeOnlyCallId = await appendNativeOnlyTool(nativePath, nativeOnlyTool);
      expect(await fixture.client.getMessages(chatId)).toEqual(beforeNativeWrite);
      const ledger = codexLedgerPath(fixture.dirs.workspace, chatId);
      expect(readCodexLedger(ledger).filter(row => row.kind === 'run-ended')).toEqual([]);

      const stopCursor = fixture.client.markEvents();
      const stopped = await fixture.client.stopChat({
        clientRequestId: crypto.randomUUID(),
        chatId,
      });
      expect(stopped.outcome).toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ServerWsMessage => event.type === 'chat-session-stopped'
          && event.chatId === chatId,
        `${chatId} chat-session-stopped`,
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await waitForInterruptedTurn(fixture.client, chatId, active.turnId, stopCursor);
      expectStoppedTurnEventOrder(
        fixture.client.eventsSince(stopCursor),
        chatId,
        active.turnId,
      );
      const stoppedRows = readCodexLedger(ledger).filter(row => row.kind === 'run-ended');
      expect(stoppedRows).toHaveLength(1);
      expect(codexRowValue(stoppedRows[0]!)).toMatchObject({ outcome: 'interrupted', origin: 'core' });
      expect((await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome).toBe('already-idle');
      expect(readCodexLedger(ledger).filter(row => row.kind === 'run-ended')).toEqual(stoppedRows);
      const afterStop = await fixture.client.getMessages(chatId);
      expect(afterStop.chatId).toBe(chatId);
      expect(afterStop.transcriptViewId).toBe(beforeNativeWrite.transcriptViewId);
      expect(afterStop.messages.filter(row => row.message.type === 'assistant-message').map(row => row.ordinal))
        .toEqual([]);

      const recoveryCommandMarker = marker('RECOVERY_COMMAND');
      const recoveryCommand = `printf ${JSON.stringify(recoveryCommandMarker)}`;
      testEnvironment.model.scriptTurn([codexCodeModeCall(
        'call_recovery_code_mode',
        `const result = await tools.exec_command({cmd: ${JSON.stringify(recoveryCommand)}}); text(result.output);`,
      )]);
      testEnvironment.model.scriptTurn([codexAssistantMessage(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recoveryRequest = liveCodexRunRequest({
        chatId,
        command: recoveryPrompt,
        permissionMode: 'bypassPermissions',
      });
      const recovery = await fixture.client.runChat(recoveryRequest);
      expect((await fixture.client.waitForTurnTerminal(chatId, recovery.turnId, {
        afterIndex: recoveryCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      const committed = readCodexLedger(ledger);
      const recoveryInputs = committed.filter(row => row.clientMessageId === recoveryRequest.clientMessageId);
      expect(recoveryInputs).toHaveLength(1);
      const inputOrdinal = recoveryInputs[0]!.ordinal;
      const output = committed.filter(row => row.kind === 'provider-row' && row.ordinal > inputOrdinal);
      const recoveryTools = output.map(codexRowValue).filter(message =>
        message.type === 'bash-tool-use' && message.toolId !== 'call_stopped',
      );
      expect(recoveryTools).toHaveLength(1);
      const tool = recoveryTools[0]!;
      expect(typeof tool.toolId).toBe('string');
      expect(tool.command).toEqual(expect.stringContaining(recoveryCommandMarker));
      const belongsToRecovery = (type: unknown, toolId: unknown) =>
        type === 'assistant-message'
        || (type === 'bash-tool-use' && toolId !== 'call_stopped')
        || (type === 'tool-result' && toolId === tool.toolId);
      const recoveryRows = output.filter(row => {
        const { type, toolId } = codexRowValue(row);
        return belongsToRecovery(type, toolId);
      });
      expect(recoveryRows.map(row => codexRowValue(row).type))
        .toEqual(['bash-tool-use', 'tool-result', 'assistant-message']);
      expect(codexRowValue(recoveryRows[2]!).content).toBe(recoveryReply);

      const page = await fixture.client.getMessages(chatId);
      const address = (viewId: string, ordinal: number) => ({ chatId, viewId, ordinal });
      const expected = recoveryRows.map(row => address(page.transcriptViewId, row.ordinal));
      const addressedRows = (viewId: string, rows: Readonly<typeof page.messages>) =>
        rows.filter(({ ordinal, message }) => ordinal > inputOrdinal
          && belongsToRecovery(message.type, 'toolId' in message ? message.toolId : undefined))
          .map(({ ordinal, message }) => ({ address: address(viewId, ordinal), message }));
      const served = addressedRows(page.transcriptViewId, page.messages);
      expect(served.map(row => row.address)).toEqual(expected);
      expect(served.map(row => row.message)).toMatchObject([
        { type: 'bash-tool-use', toolId: tool.toolId, command: tool.command },
        { type: 'tool-result', toolId: tool.toolId },
        { type: 'assistant-message', content: recoveryReply },
      ]);
      expect(fixture.client.eventsSince(recoveryCursor).flatMap(event =>
        event.type === 'chat-messages' && event.chatId === chatId
          ? addressedRows(event.transcriptViewId, event.messages)
          : [],
      )).toEqual(served);
      expect(page.transcriptViewId).toBe(beforeNativeWrite.transcriptViewId);
      const storedTools = committed.flatMap(row => {
        if (row.kind !== 'provider-row') return [];
        const { type, toolId } = codexRowValue(row);
        return typeof toolId === 'string' && typeof type === 'string'
          ? [{ address: address(page.transcriptViewId, row.ordinal), type, toolId }] : [];
      });
      expect(storedTools.filter(row => row.toolId === nativeOnlyCallId)).toEqual([]);
      const toolRows = (view: string, rows: Readonly<typeof page.messages>): typeof storedTools => rows.flatMap(({ ordinal, message }) =>
        'toolId' in message ? [{ address: address(view, ordinal), type: message.type, toolId: message.toolId }] : [],
      );
      expect(toolRows(page.transcriptViewId, page.messages)).toEqual(storedTools);
      const liveTools = fixture.client.eventsSince(stopCursor).flatMap(event =>
        event.type === 'chat-messages' && event.chatId === chatId
          ? toolRows(event.transcriptViewId, event.messages) : [],
      );
      expect(liveTools).toEqual(storedTools.filter(row => row.address.ordinal > beforeNativeWrite.lastOrdinal));
      const finalTerminals = committed.filter(row => row.kind === 'run-ended');
      expect(finalTerminals).toHaveLength(2);
      expect(finalTerminals[0]).toEqual(stoppedRows[0]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  });

  test('imports a long legacy native tool tail before exactly one final assistant message', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('NATIVE_TAIL_PROMPT');
    const baselineReply = marker('NATIVE_TAIL_BASELINE');
    const toolMarker = marker('NATIVE_TAIL_TOOL');
    const finalReply = marker('NATIVE_TAIL_FINAL');
    const toolCount = 30;
    testEnvironment.model.scriptTurn([codexAssistantMessage(baselineReply)]);

    await withIntegrationFixture('codex-native-tail-final-message', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: baselineReply,
        afterIndex: cursor,
      });

      const nativePath = await waitForNativeSessionPath(fixture.dirs, chatId);
      await rewriteHistoryModeAsLegacy(nativePath);
      await appendNativeToolTail(nativePath, { finalReply, toolMarker, toolCount });
      await reloadFromNativeHistory(fixture, chatId);

      const page = await fixture.client.getMessages(chatId, { limit: 200 });
      const compactionIndex = page.messages.findLastIndex(
        (entry) => entry.message.type === 'compaction',
      );
      expect(compactionIndex).toBeGreaterThanOrEqual(0);
      const importedTail = page.messages.slice(compactionIndex);
      const expectedToolTypes = Array.from(
        { length: toolCount },
        () => ['bash-tool-use', 'tool-result'] as const,
      ).flat();
      expect(importedTail.map((entry) => entry.message.type)).toEqual([
        'compaction',
        ...expectedToolTypes,
        'assistant-message',
      ]);
      expect(messagesOfType(importedTail, 'bash-tool-use').map((message) => message.command))
        .toEqual(Array.from({ length: toolCount }, (_, index) => `printf ${toolMarker}-${index}`));
      expect(messagesOfType(importedTail, 'tool-result').map((message) => message.content))
        .toEqual(Array.from({ length: toolCount }, (_, index) => ({ raw: `${toolMarker}-result-${index}` })));
      expect(assistantContents(page.messages).filter((content) => content === finalReply))
        .toEqual([finalReply]);
      expect(page.messages.at(-1)).toMatchObject({
        ordinal: expect.any(Number),
        message: { type: 'assistant-message', content: finalReply },
      });
      const snapshot = await fixture.client.getChatSnapshot(chatId, 50);
      expect(snapshot.transcript.availability).toBe('available');
      if (snapshot.transcript.availability !== 'available') {
        throw new Error('The reloaded Codex transcript is unavailable.');
      }
      expect(snapshot.transcript.messages.at(-1)).toMatchObject({
        ordinal: page.messages.at(-1)?.ordinal,
        message: { type: 'assistant-message', content: finalReply },
      });
      const listed = (await fixture.client.listChats()).sessions.find(
        (session) => session.id === chatId,
      );
      expect(listed?.preview.lastMessage).toBe(finalReply);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  }, 120_000);
});

function marker(label: string): string {
  return `SCRIPTED_CODEX_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      await access(path);
      return;
    } catch {
      await Bun.sleep(25);
    }
  }
  throw new Error(`Codex never created ${path}.`);
}

async function waitForNativeSessionPath(
  directories: IntegrationDirectories,
  chatId: string,
): Promise<string> {
  return waitForPersistedChat({
    directories,
    chatId,
    timeoutMs: LIVE_TURN_TIMEOUT_MS,
    timeoutMessage: `Codex never persisted a native path for ${chatId}.`,
    select: (chat) => {
      const nativePath = chat.nativeSession?.value.path;
      return typeof nativePath === 'string' && nativePath.length > 0 ? nativePath : null;
    },
  });
}

async function appendNativeOnlyTool(nativePath: string, markerText: string): Promise<string> {
  const timestamp = new Date().toISOString();
  const callId = `native-only-${crypto.randomUUID()}`;
  await appendFile(nativePath, [
    JSON.stringify({
      timestamp,
      type: 'response_item',
      payload: {
        type: 'function_call',
        name: 'shell',
        call_id: callId,
        arguments: JSON.stringify({ command: ['printf', markerText] }),
      },
    }),
    JSON.stringify({
      timestamp,
      type: 'response_item',
      payload: { type: 'function_call_output', call_id: callId, output: markerText },
    }),
    '',
  ].join('\n'));
  return callId;
}

async function rewriteHistoryModeAsLegacy(nativePath: string): Promise<void> {
  const lines = (await readFile(nativePath, 'utf8')).split('\n');
  const metadataIndex = lines.findIndex((line) => line.trim());
  const metadata = JSON.parse(lines[metadataIndex]!) as {
    type?: unknown;
    payload?: Record<string, unknown>;
  };
  if (metadata.type !== 'session_meta' || !metadata.payload) {
    throw new Error('Codex transcript has no session metadata');
  }
  const payload: Record<string, unknown> = { ...metadata.payload, history_mode: 'legacy' };
  delete payload.history_base;
  lines[metadataIndex] = JSON.stringify({ ...metadata, payload });
  await writeFile(nativePath, lines.join('\n'));
}

async function appendNativeToolTail(
  nativePath: string,
  input: { finalReply: string; toolCount: number; toolMarker: string },
): Promise<void> {
  const entries: unknown[] = [{
    timestamp: '2026-08-15T12:00:00.000Z',
    type: 'event_msg',
    payload: { type: 'context_compacted' },
  }];
  for (let index = 0; index < input.toolCount; index += 1) {
    const callId = `native-tail-${index}`;
    entries.push(
      {
        timestamp: new Date(Date.UTC(2026, 7, 15, 12, 0, index + 1)).toISOString(),
        type: 'response_item',
        payload: {
          type: 'function_call',
          name: 'exec_command',
          call_id: callId,
          arguments: JSON.stringify({ command: `printf ${input.toolMarker}-${index}` }),
        },
      },
      {
        timestamp: new Date(Date.UTC(2026, 7, 15, 12, 1, index + 1)).toISOString(),
        type: 'response_item',
        payload: {
          type: 'function_call_output',
          call_id: callId,
          output: `${input.toolMarker}-result-${index}`,
        },
      },
    );
  }
  entries.push(
    {
      timestamp: '2026-08-15T12:02:00.000Z',
      type: 'response_item',
      payload: {
        type: 'message',
        role: 'assistant',
        content: [{ type: 'output_text', text: input.finalReply }],
      },
    },
    {
      timestamp: '2026-08-15T12:02:01.000Z',
      type: 'event_msg',
      payload: { type: 'task_complete', last_agent_message: input.finalReply },
    },
  );
  await appendFile(nativePath, `${entries.map((entry) => JSON.stringify(entry)).join('\n')}\n`);
}
