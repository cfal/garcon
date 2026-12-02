import { Database } from 'bun:sqlite';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { GarconApiError, GarconWsRequestError } from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  openCodeNativeSession,
  readOpenCodeSessionCount,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

const FORMER_OPENCODE_REQUEST_TIMEOUT_MS = 10_000;

describe.skipIf(process.platform !== 'linux')('scripted OpenCode long-running fork', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('waits for native replay beyond the ordinary request timeout without warning spam', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('SOURCE_PROMPT');
    const reply = marker('SOURCE_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-long-fork', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const sourceTurn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: sourceTurn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const sourceNative = await openCodeNativeSession(fixture, sourceChatId);
      const forkPath = `/session/${encodeURIComponent(sourceNative.agentSessionId)}/fork`;
      const transport = OpenCodeTransportController.forFixture(fixture);
      await transport.holdNextResponse(forkPath);
      const forkChatId = fixture.newChatId();
      const outcome = fixture.client.forkChat({ sourceChatId, chatId: forkChatId }).then(
        (value) => ({ status: 'fulfilled' as const, value }),
        (error) => ({ status: 'rejected' as const, error }),
      );
      const responseId = await transport.waitForResponseHeld(forkPath);

      try {
        const beforeRelease = await Promise.race([
          outcome,
          Bun.sleep(FORMER_OPENCODE_REQUEST_TIMEOUT_MS + 250).then(() => 'still-pending' as const),
        ]);
        expect(beforeRelease).toBe('still-pending');
      } finally {
        await transport.releaseResponse(responseId);
      }

      const forkResult = await outcome;
      if (forkResult.status === 'rejected') throw forkResult.error;
      expect(forkResult.value.chat.id).toBe(forkChatId);
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([prompt]);
      expect(assistantContents(fork.messages)).toEqual([reply]);
      const forkNative = await openCodeNativeSession(fixture, forkChatId);
      expect(unroutedWarningSessionIds(
        fixture.executionLogs,
      )).not.toContain(forkNative.agentSessionId);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('finishes replay and deletes the native child when fork-run admission is stopped', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('CANCEL_SOURCE_PROMPT');
    const reply = marker('CANCEL_SOURCE_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-cancelled-fork', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const sourceTurn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await fixture.client.waitForTurnTerminal(sourceChatId, sourceTurn.turnId);

      const sourceNative = await openCodeNativeSession(fixture, sourceChatId);
      const forkPath = `/session/${encodeURIComponent(sourceNative.agentSessionId)}/fork`;
      const transport = OpenCodeTransportController.forFixture(fixture);
      await transport.holdNextResponse(forkPath);
      const forkChatId = fixture.newChatId();
      const outcome = fixture.client.forkRunChat({
        ...scriptedOpenCodeRunRequest({
          chatId: forkChatId,
          command: marker('CANCELLED_FORK_PROMPT'),
        }),
        sourceChatId,
      }).then(
        (value) => ({ status: 'fulfilled' as const, value }),
        (error) => ({ status: 'rejected' as const, error }),
      );
      const responseId = await transport.waitForResponseHeld(forkPath);

      await fixture.client.waitForStartupPreferences();
      const stopping = fixture.garcon.stop();
      await waitForGarconLog(() => fixture.garcon.logs, 'server: shutting down...');
      expect((await transport.requests()).some((request) => request.method === 'DELETE')).toBe(false);
      await transport.releaseResponse(responseId);
      const deleted = await transport.waitForRequest('DELETE', '/session/');
      expect(deleted.path).not.toBe(`/session/${encodeURIComponent(sourceNative.agentSessionId)}`);
      await stopping;
      expect((await outcome).status).toBe('rejected');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-ADOPT.08-OPENCODE-SCRIPTED-01] preserves the current view and discards a fork when selected native history is unreadable', async () => {
    const environment = requireEnvironment();
    const prompt = marker('UNREADABLE_NATIVE_SOURCE');
    const reply = marker('UNREADABLE_NATIVE_REPLY');
    environment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-selected-native-history-failure', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const sourceTurn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId, projectPath: fixture.dirs.project, command: prompt,
      }));
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: sourceTurn.turnId, marker: reply, afterIndex: cursor });
      const source = await openCodeNativeSession(fixture, sourceChatId);
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, sourceChatId);
      const before = await fixture.client.getMessages(sourceChatId);
      const rows = probeTranscriptLedger(ledger);
      expect(readOpenCodeSessionCount(source.databasePath)).toBe(1);

      const saved = corruptFirstMessage(source.databasePath, source.agentSessionId);
      try {
        const failure = await rejectionOf(fixture.client.reloadChat(sourceChatId));
        expect(failure).toBeInstanceOf(GarconWsRequestError);
        expect(failure).toMatchObject({ response: { code: 'HISTORY_LOAD_FAILED' } });
        expect(await fixture.client.getMessages(sourceChatId)).toEqual(before);
        expect(probeTranscriptLedger(ledger)).toEqual(rows);
      } finally {
        const db = new Database(source.databasePath);
        try {
          db.query('UPDATE message SET data = ? WHERE id = ?').run(saved.data, saved.id);
        } finally {
          db.close();
        }
      }

      const transport = OpenCodeTransportController.forFixture(fixture);
      const forkPath = `/session/${encodeURIComponent(source.agentSessionId)}/fork`;
      const childChatId = fixture.newChatId();
      await transport.holdNextResponse(forkPath);
      const outcome = fixture.client.forkChat({ sourceChatId, chatId: childChatId }).then(
        () => null,
        (error: unknown) => error,
      );
      const response = await transport.waitForResponseHeld(forkPath);
      let childId: string;
      try {
        const db = new Database(source.databasePath, { readonly: true });
        try {
          const children = db.query<{ id: string }, [string]>('SELECT id FROM session WHERE id != ?').all(source.agentSessionId);
          expect(children).toHaveLength(1);
          childId = children[0]!.id;
        } finally {
          db.close();
        }
        corruptFirstMessage(source.databasePath, childId);
      } finally {
        await transport.releaseResponse(response);
      }
      expect(await outcome).toBeInstanceOf(GarconApiError);
      await transport.waitForRequest('GET', `/session/${encodeURIComponent(childId)}/message`);
      await transport.waitForRequest('DELETE', `/session/${encodeURIComponent(childId)}`);
      expect(readOpenCodeSessionCount(source.databasePath)).toBe(1);
      expect((await fixture.client.listChats()).sessions.map(({ id }) => id)).toEqual([sourceChatId]);
      const childLedger = transcriptLedgerPath(fixture.dirs.workspace, childChatId);
      if (existsSync(childLedger)) {
        // Collision detection may have opened the file, but no view may have been seeded.
        const db = new Database(childLedger, { readonly: true });
        try {
          expect(db.query('SELECT view_id FROM transcript_views').all()).toEqual([]);
          expect(db.query('SELECT ordinal FROM transcript_rows').all()).toEqual([]);
        } finally {
          db.close();
        }
      }
      expect(await fixture.client.getMessages(sourceChatId)).toEqual(before);
      expect(probeTranscriptLedger(ledger)).toEqual(rows);

      const repaired = await fixture.client.forkChat({ sourceChatId, chatId: childChatId });
      expect(repaired.chat.id).toBe(childChatId);
      const child = await fixture.client.getMessages(childChatId);
      expect(userContents(child.messages)).toEqual([prompt]);
      expect(assistantContents(child.messages)).toEqual([reply]);
    }, withScriptedOpenCode());
  }, 120_000);
});

function corruptFirstMessage(path: string, sessionId: string): { id: string; data: string } {
  const db = new Database(path);
  try {
    const stored = db.query<{ id: string; data: string }, [string]>(`
      SELECT id, data FROM message WHERE session_id = ? ORDER BY id LIMIT 1
    `).get(sessionId);
    if (!stored) throw new Error(`Native session ${sessionId} had no message to corrupt.`);
    db.query('UPDATE message SET data = ? WHERE id = ?').run('{}', stored.id);
    return stored;
  } finally {
    db.close();
  }
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  const testEnvironment = requireEnvironment();
  return {
    resolveServerEnvironment: testEnvironment.resolveServerEnvironment,
    prepareWorkspace: testEnvironment.prepareWorkspace,
    afterGarconStop: testEnvironment.afterGarconStop,
    extraDiagnostics: testEnvironment.extraDiagnostics,
  };
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_FORK_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

function unroutedWarningSessionIds(lines: readonly string[]): string[] {
  const sessionIds: string[] = [];
  for (let index = 0; index < lines.length; index += 1) {
    if (!lines[index]?.includes('Ignoring an OpenCode event without an operation identity')) {
      continue;
    }
    const detail = lines.slice(index + 1, index + 12).find((line) => line.includes('sessionId:'));
    const match = detail?.match(/sessionId: "([^"]+)"/);
    if (match?.[1]) sessionIds.push(match[1]);
  }
  return sessionIds;
}

async function waitForGarconLog(
  readLines: () => readonly string[],
  marker: string,
): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    if (readLines().some((line) => line.includes(marker))) return;
    await Bun.sleep(15);
  }
  throw new Error(`Garcon never logged ${marker}.`);
}
