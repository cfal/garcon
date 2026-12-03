import { describe, expect, test } from 'bun:test';
import { randomUUID } from 'node:crypto';
import { access, mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentCatalogEntry } from '../../../contract/agents.js';
import type { TransientFeedRow } from '../../../contract/chat-transient-feed.js';
import type { PrimaryWsServerMessage as ServerWsMessage } from '../../../contract/ws-protocol.js';
import { assistantContents } from '../../support/chat-assertions.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { reloadFromNativeHistory } from '../../support/live-agent.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';
import { droppedTranscriptSinkWarnings } from '../../support/transcript-sink-warnings.js';

const FAKE_CODEX = fileURLToPath(new URL(
  '../../support/fake-codex-app-server.ts',
  import.meta.url,
));
const SYSTEM_PATH = `${dirname(process.execPath)}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`;
const PERMISSION_OCCURRENCE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

describe('Codex producer routing', () => {
  test('delivers former goal syntax through ordinary start and resume', async () => {
    await withIntegrationFixture('codex-ordinary-slash-input', async (fixture) => {
      const codex = await codexAgent(fixture);
      expect(codex).not.toHaveProperty('supportsGoals');
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const request = startRequest(fixture, codex, chatId, '/goal status');
      const trace = Boolean(process.env.GARCON_TEST_TRACE_DIR);
      const first = trace
        ? await startAndObserveStartupPreferences(fixture.client, request)
        : await fixture.client.startChat(request);
      await fixture.client.waitForTurnTerminal(chatId, first.turnId, { afterIndex: firstCursor });

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(runRequest(codex, chatId, '/goal pause'));
      await fixture.client.waitForTurnTerminal(chatId, second.turnId, { afterIndex: secondCursor });

      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(assistantContents(messages)).toEqual([
        'codex-live-/goal status', 'codex-live2-/goal status',
        'codex-live-/goal pause', 'codex-live2-/goal pause',
      ]);
      expect(first.turnId).not.toBe(second.turnId);
      if (trace) await fixture.client.ping();
    }, { serverEnvironment: {
      GARCON_CODEX_CLI: FAKE_CODEX,
      PATH: SYSTEM_PATH,
      INTEGRATION_CODEX_STREAMING_TURN: '1',
    } });
  }, 30_000);

  test('denies an approval emitted by an interrupted client after its replacement starts', async () => {
    let controlDirectory = '';
    let turnReleasePath = '';
    await withIntegrationFixture('codex-stale-approval-routing', async (fixture) => {
      const codex = await codexAgent(fixture);
      const chatId = fixture.newChatId();
      const firstPrompt = `source-${randomUUID()}`;
      const first = await fixture.client.startChat(startRequest(
        fixture,
        codex,
        chatId,
        firstPrompt,
      ));
      await waitForAssistant(fixture, chatId, `codex-live2-${firstPrompt}`);

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        clientRequestId: randomUUID(),
        chatId,
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stopCursor });

      const replacementPrompt = `replacement-${randomUUID()}`;
      const replacementCursor = fixture.client.markEvents();
      const replacement = await fixture.client.runChat(runRequest(codex, chatId, replacementPrompt));
      await waitForAssistant(fixture, chatId, `codex-live2-${replacementPrompt}`);

      const staleCommand = `echo stale-${randomUUID()}`;
      const controlName = 'stale-source-approval.request.json';
      await writeFile(join(controlDirectory, controlName), JSON.stringify({
        target: 'started',
        nativeTurn: 'interrupted',
        requestId: 7_001,
        command: staleCommand,
      }));

      try {
        const outcome = await waitForApprovalOutcome(
          fixture,
          join(controlDirectory, `${controlName}.response.json`),
          chatId,
          replacementCursor,
        );
        expect(outcome).toEqual({
          kind: 'denied',
          response: { result: { decision: 'decline' }, error: null },
        });

        const snapshot = await fixture.client.getChatSnapshot(chatId, 100);
        expect(JSON.stringify(snapshot.transientFeed.rows)).not.toContain(staleCommand);
        expect(JSON.stringify((await fixture.client.getMessages(chatId)).messages)).not.toContain(staleCommand);
        expect(JSON.stringify(fixture.client.eventsSince(replacementCursor))).not.toContain(staleCommand);
      } finally {
        await writeFile(turnReleasePath, 'release');
        await fixture.client.waitForTurnTerminal(chatId, replacement.turnId, {
          afterIndex: replacementCursor,
        });
      }

      expect(first.turnId).not.toBe(replacement.turnId);
    }, {
      resolveServerEnvironment(directories) {
        controlDirectory = join(directories.root, 'codex-routing-controls');
        turnReleasePath = join(directories.root, 'codex-turn-release');
        return {
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_ROUTING_CONTROL_DIR: controlDirectory,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_TURN_RELEASE: turnReleasePath,
        };
      },
      async prepareWorkspace() {
        await mkdir(controlDirectory, { recursive: true });
      },
    });
  }, 30_000);

  test('[TLV5-PERM.01-CODEX-SCRIPTED-01] [TLV5-PERM.04-CODEX-SCRIPTED-01] keeps reused native approval ids bound to their exact occurrences', async () => {
    let controlDirectory = '';
    let turnReleasePath = '';
    await withIntegrationFixture('codex-reused-approval-routing', async (fixture) => {
      const codex = await codexAgent(fixture);
      const chatId = fixture.newChatId();
      const prompt = `reused-approval-${randomUUID()}`;
      const turnCursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(startRequest(fixture, codex, chatId, prompt));
      await waitForAssistant(fixture, chatId, `codex-live2-${prompt}`);

      const nativeRequestId = 7_101;
      const firstCommand = `echo first-${randomUUID()}`;
      const firstControl = 'reused-approval-first.request.json';
      const firstResponse = join(controlDirectory, `${firstControl}.response.json`);
      const firstCursor = fixture.client.markEvents();
      await writeFile(join(controlDirectory, firstControl), JSON.stringify({
        target: 'started',
        requestId: nativeRequestId,
        command: firstCommand,
      }));
      const first = await fixture.client.waitForTransientPermission(
        chatId,
        undefined,
        { afterIndex: firstCursor },
      );
      await expectPermissionAt(fixture, chatId, first, firstCommand);
      const serverInstanceId = (await fixture.client.getChatSnapshot(chatId, 0))
        .transientFeed.serverInstanceId;
      const firstDecision = await fixture.client.sendPermissionDecision({
        clientRequestId: randomUUID(),
        chatId,
        permissionOccurrenceId: first.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        control: transientPermissionControl(serverInstanceId, chatId, first),
      });
      expect(firstDecision.status).toBe('accepted');
      expect(await waitForJson(firstResponse)).toEqual({
        result: { decision: 'accept' },
        error: null,
      });

      const secondCommand = `echo second-${randomUUID()}`;
      const secondControl = 'reused-approval-second.request.json';
      const secondResponse = join(controlDirectory, `${secondControl}.response.json`);
      const secondCursor = fixture.client.markEvents();
      await writeFile(join(controlDirectory, secondControl), JSON.stringify({
        target: 'started',
        requestId: nativeRequestId,
        command: secondCommand,
      }));
      const second = await fixture.client.waitForTransientPermission(
        chatId,
        undefined,
        { afterIndex: secondCursor },
      );
      await expectPermissionAt(fixture, chatId, second, secondCommand);
      expect(first.permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
      expect(second.permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
      expect(first.permissionOccurrenceId).not.toBe(String(nativeRequestId));
      expect(second.permissionOccurrenceId).not.toBe(first.permissionOccurrenceId);

      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: randomUUID(),
        chatId,
        permissionOccurrenceId: first.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: transientPermissionControl(serverInstanceId, chatId, first),
      }))).toMatchObject({
        status: 409,
        body: {
          errorCode: 'PERMISSION_NOT_ACTIONABLE',
          retryable: false,
        },
      });
      expect(await pathExists(secondResponse)).toBe(false);

      const secondDecision = await fixture.client.sendPermissionDecision({
        clientRequestId: randomUUID(),
        chatId,
        permissionOccurrenceId: second.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: transientPermissionControl(serverInstanceId, chatId, second),
      });
      expect(secondDecision.status).toBe('accepted');
      expect(await waitForJson(secondResponse)).toEqual({
        result: { decision: 'decline' },
        error: null,
      });

      const permissionRows = (await fixture.client.getMessages(chatId)).messages.flatMap((entry) => {
        const message = entry.message;
        if (message.type !== 'permission-request' && message.type !== 'permission-resolved') {
          return [];
        }
        return [{
          type: message.type,
          permissionOccurrenceId: message.permissionOccurrenceId,
        }];
      });
      expect(permissionRows).toEqual([
        {
          type: 'permission-request',
          permissionOccurrenceId: first.permissionOccurrenceId,
        },
        {
          type: 'permission-resolved',
          permissionOccurrenceId: first.permissionOccurrenceId,
        },
        {
          type: 'permission-request',
          permissionOccurrenceId: second.permissionOccurrenceId,
        },
        {
          type: 'permission-resolved',
          permissionOccurrenceId: second.permissionOccurrenceId,
        },
      ]);

      await writeFile(turnReleasePath, 'release');
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: turnCursor });
    }, {
      resolveServerEnvironment(directories) {
        controlDirectory = join(directories.root, 'codex-reused-approval-controls');
        turnReleasePath = join(directories.root, 'codex-reused-approval-release');
        return {
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_ROUTING_CONTROL_DIR: controlDirectory,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_TURN_RELEASE: turnReleasePath,
        };
      },
      async prepareWorkspace() {
        await mkdir(controlDirectory, { recursive: true });
      },
    });
  }, 30_000);

  test('[TLV5-L07.03-CODEX-SCRIPTED-01] drops content emitted by the old native client after transcript replacement', async () => {
    let controlDirectory = '';
    let turnReleasePath = '';
    await withIntegrationFixture('codex-stale-content-routing', async (fixture) => {
      const codex = await codexAgent(fixture);
      const chatId = fixture.newChatId();
      const firstPrompt = `source-content-${randomUUID()}`;
      await fixture.client.startChat(startRequest(fixture, codex, chatId, firstPrompt));
      await waitForAssistant(fixture, chatId, `codex-live2-${firstPrompt}`);

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        clientRequestId: randomUUID(),
        chatId,
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stopCursor });

      const replacedView = (await fixture.client.getMessages(chatId)).transcriptViewId;
      await reloadFromNativeHistory(fixture, chatId);
      expect((await fixture.client.getMessages(chatId)).transcriptViewId).not.toBe(replacedView);

      const replacementPrompt = `replacement-content-${randomUUID()}`;
      const replacementCursor = fixture.client.markEvents();
      const replacement = await fixture.client.runChat(runRequest(codex, chatId, replacementPrompt));
      await waitForAssistant(fixture, chatId, `codex-live2-${replacementPrompt}`);
      const before = await fixture.client.getMessages(chatId);
      const feedBefore = (await fixture.client.getChatSnapshot(chatId, 0)).transientFeed;
      await waitForPublishedOrdinal(fixture, before, before.pageNewestOrdinal, replacementCursor);
      const appendCursor = fixture.client.markEvents();

      const staleContent = `stale-content-${randomUUID()}`;
      const currentContent = `current-content-${randomUUID()}`;
      const staleControl = 'stale-source.message.json';
      const currentControl = 'current-source.message.json';
      const acknowledgementCommand = `acknowledge-stale-${randomUUID()}`;
      const acknowledgementControl = 'stale-source-ack.request.json';
      await writeFile(join(controlDirectory, staleControl), JSON.stringify({
        target: 'started',
        nativeTurn: 'interrupted',
        content: staleContent,
      }));

      try {
        await waitForPath(join(controlDirectory, `${staleControl}.sent`));
        await writeFile(join(controlDirectory, acknowledgementControl), JSON.stringify({
          target: 'started',
          nativeTurn: 'interrupted',
          requestId: 7_002,
          command: acknowledgementCommand,
        }));
        expect(await waitForApprovalOutcome(
          fixture,
          join(controlDirectory, `${acknowledgementControl}.response.json`),
          chatId,
          appendCursor,
        )).toEqual({
          kind: 'denied',
          response: { result: { decision: 'decline' }, error: null },
        });

        await writeFile(join(controlDirectory, currentControl), JSON.stringify({
          target: 'started',
          content: currentContent,
        }));
        await waitForPath(join(controlDirectory, `${currentControl}.sent`));
        await expectOneAssistantAppend(fixture, before, appendCursor, currentContent);
        expect((await fixture.client.getChatSnapshot(chatId, 0)).transientFeed).toEqual(feedBefore);
      } finally {
        await writeFile(turnReleasePath, 'release');
        await fixture.client.waitForTurnTerminal(chatId, replacement.turnId, {
          afterIndex: replacementCursor,
        });
      }
    }, {
      resolveServerEnvironment(directories) {
        controlDirectory = join(directories.root, 'codex-content-routing-controls');
        turnReleasePath = join(directories.root, 'codex-content-turn-release');
        return {
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_ROUTING_CONTROL_DIR: controlDirectory,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_TURN_RELEASE: turnReleasePath,
        };
      },
      async prepareWorkspace() {
        await mkdir(controlDirectory, { recursive: true });
      },
    });
  }, 30_000);

  test('[TLV5-L07.08-CODEX-CROSS-CHAT-SCRIPTED-01] absorbs a stale publish without failing another chat', async () => {
    let controlDirectory = '';
    let turnReleasePath = '';
    await withIntegrationFixture('codex-cross-chat-stale-publish', async (fixture) => {
      const codex = await codexAgent(fixture);
      const staleChatId = fixture.newChatId();
      const stalePrompt = `stale-chat-${randomUUID()}`;
      await fixture.client.startChat(startRequest(fixture, codex, staleChatId, stalePrompt));
      await waitForAssistant(fixture, staleChatId, `codex-live2-${stalePrompt}`);
      const staleThreadId = await agentSessionId(fixture, staleChatId);

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        clientRequestId: randomUUID(),
        chatId: staleChatId,
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(staleChatId, false, { afterIndex: stopCursor });
      const staleViewId = (await fixture.client.getMessages(staleChatId)).transcriptViewId;
      await reloadFromNativeHistory(fixture, staleChatId);
      const staleBefore = await fixture.client.getMessages(staleChatId);
      expect(staleBefore.transcriptViewId).not.toBe(staleViewId);

      const liveChatId = fixture.newChatId();
      const livePrompt = `live-chat-${randomUUID()}`;
      const liveCursor = fixture.client.markEvents();
      const liveTurn = await fixture.client.startChat(
        startRequest(fixture, codex, liveChatId, livePrompt),
      );
      await waitForAssistant(fixture, liveChatId, `codex-live2-${livePrompt}`);
      const liveThreadId = await agentSessionId(fixture, liveChatId);
      expect(liveThreadId).not.toBe(staleThreadId);
      const liveBefore = await fixture.client.getMessages(liveChatId);
      await waitForPublishedOrdinal(fixture, liveBefore, liveBefore.pageNewestOrdinal, liveCursor);
      const appendCursor = fixture.client.markEvents();

      const dropLogCursor = fixture.executionLogs.length;
      const staleContent = `cross-chat-stale-${randomUUID()}`;
      const staleControl = 'cross-chat-stale.message.json';
      await writeFile(join(controlDirectory, staleControl), JSON.stringify({
        target: 'started',
        targetThreadId: staleThreadId,
        content: staleContent,
      }));
      await waitForPath(join(controlDirectory, `${staleControl}.sent`));

      // The unsupported request acts as a same-client JSON-RPC barrier after the controlled row.
      const barrierCommand = `cross-chat-stale-barrier-${randomUUID()}`;
      const barrierControl = 'cross-chat-stale-barrier.request.json';
      await writeFile(join(controlDirectory, barrierControl), JSON.stringify({
        target: 'started',
        targetThreadId: staleThreadId,
        requestId: 7_003,
        command: barrierCommand,
        method: 'integration/testBarrier',
      }));
      expect(await waitForApprovalOutcome(
        fixture,
        join(controlDirectory, `${barrierControl}.response.json`),
        staleChatId,
        appendCursor,
      )).toEqual({
        kind: 'denied',
        response: {
          result: null,
          error: {
            code: -32601,
            message: 'Unsupported Codex app-server request: integration/testBarrier',
          },
        },
      });

      const liveContent = `cross-chat-live-${randomUUID()}`;
      const liveControl = 'cross-chat-live.message.json';
      await writeFile(join(controlDirectory, liveControl), JSON.stringify({
        target: 'started',
        targetThreadId: liveThreadId,
        content: liveContent,
      }));
      await waitForPath(join(controlDirectory, `${liveControl}.sent`));
      await expectOneAssistantAppend(fixture, liveBefore, appendCursor, liveContent);
      expect(await fixture.client.getMessages(staleChatId)).toEqual(staleBefore);
      expect(liveRows(fixture, staleChatId, appendCursor)).toEqual([]);

      const dropLogLines = fixture.executionLogs.slice(dropLogCursor);
      const dropLogs = dropLogLines.join('\n');
      const warnings = droppedTranscriptSinkWarnings(dropLogLines, 'codex');
      expect(warnings).toHaveLength(1);
      expect(warnings[0]).toMatchObject({ chatId: staleChatId, eventType: 'rows' });
      expect(dropLogs).not.toContain(staleContent);

      await writeFile(turnReleasePath, 'release');
      await fixture.client.waitForTurnTerminal(liveChatId, liveTurn.turnId, {
        afterIndex: liveCursor,
      });
    }, {
      resolveServerEnvironment(directories) {
        controlDirectory = join(directories.root, 'codex-cross-chat-routing-controls');
        turnReleasePath = join(directories.root, 'codex-cross-chat-turn-release');
        return {
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_ROUTING_CONTROL_DIR: controlDirectory,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_TURN_RELEASE: turnReleasePath,
        };
      },
      async prepareWorkspace() {
        await mkdir(controlDirectory, { recursive: true });
      },
    });
  }, 30_000);
});

function startRequest(
  fixture: IntegrationFixture,
  codex: AgentCatalogEntry,
  chatId: string,
  command: string,
) {
  return {
    origin: 'interactive' as const,
    clientRequestId: randomUUID(),
    clientMessageId: randomUUID(),
    chatId,
    agentId: 'codex',
    projectPath: fixture.dirs.project,
    model: codex.defaultModel,
    permissionMode: 'default' as const,
    thinkingMode: 'none' as const,
    agentSettings: codex.defaultSettings,
    command,
  };
}

function runRequest(codex: AgentCatalogEntry, chatId: string, command: string) {
  return {
    clientRequestId: randomUUID(),
    clientMessageId: randomUUID(),
    chatId,
    command,
    permissionMode: 'default' as const,
    thinkingMode: 'none' as const,
    agentSettings: codex.defaultSettings,
    model: codex.defaultModel,
  };
}

async function codexAgent(fixture: IntegrationFixture): Promise<AgentCatalogEntry> {
  const codex = (await fixture.client.listAgentCatalog()).agents.find((agent) => agent.id === 'codex');
  if (!codex) throw new Error('Codex integration is missing from the agent catalog');
  return codex;
}

async function agentSessionId(fixture: IntegrationFixture, chatId: string): Promise<string> {
  const chat = await waitForPersistedNativeSession({
    directories: fixture.dirs,
    chatId,
    agentId: 'codex',
  });
  if (typeof chat.agentSessionId !== 'string' || !chat.agentSessionId) {
    throw new Error(`Codex chat ${chatId} has no native session.`);
  }
  return chat.agentSessionId;
}

async function waitForAssistant(
  fixture: IntegrationFixture,
  chatId: string,
  content: string,
): Promise<void> {
  const deadline = Date.now() + 10_000;
  let observed: string[] = [];
  while (Date.now() < deadline) {
    observed = assistantContents((await fixture.client.getMessages(chatId)).messages);
    if (observed.includes(content)) return;
    await Bun.sleep(20);
  }
  throw new Error(`Timed out waiting for ${content}. Observed: ${JSON.stringify(observed)}`);
}

async function expectPermissionAt(
  fixture: IntegrationFixture,
  chatId: string,
  permission: TransientFeedRow,
  command: string,
): Promise<void> {
  const page = await fixture.client.getMessages(chatId);
  expect(page.chatId).toBe(chatId);
  expect(page.transcriptViewId).toBe(permission.transcript.transcriptViewId);
  expect(page.messages.find(row => row.ordinal === permission.transcript.afterOrdinal))
    .toMatchObject({ message: {
      type: 'permission-request', permissionOccurrenceId: permission.permissionOccurrenceId,
      requestedTool: { type: 'bash-tool-use', command },
    } });
}

function liveRows(fixture: IntegrationFixture, chatId: string, cursor: number) {
  return fixture.client.eventsSince(cursor).flatMap(event =>
    event.type === 'chat-messages' && event.chatId === chatId
      ? event.messages.map(row => ({ chatId, transcriptViewId: event.transcriptViewId, ...row }))
      : [],
  );
}

async function waitForPublishedOrdinal(
  fixture: IntegrationFixture,
  { chatId, transcriptViewId }: { chatId: string; transcriptViewId: string },
  ordinal: number,
  cursor: number,
): Promise<void> {
  await fixture.client.waitForEvent(
    (event): event is Extract<ServerWsMessage, { type: 'chat-messages' }> =>
      event.type === 'chat-messages' && event.chatId === chatId && event.transcriptViewId === transcriptViewId
      && event.messages.some(row => row.ordinal === ordinal),
    `${chatId}/${transcriptViewId}/${ordinal}`,
    { afterIndex: cursor },
  );
}

async function expectOneAssistantAppend(
  fixture: IntegrationFixture,
  before: Awaited<ReturnType<IntegrationFixture['client']['getMessages']>>,
  cursor: number,
  content: string,
): Promise<void> {
  const { chatId, transcriptViewId, lastOrdinal } = before;
  const ordinal = lastOrdinal + 1;
  await waitForPublishedOrdinal(fixture, before, ordinal, cursor);
  const page = await fixture.client.getMessages(chatId);
  expect({ chatId: page.chatId, transcriptViewId: page.transcriptViewId, lastOrdinal: page.lastOrdinal })
    .toEqual({ chatId, transcriptViewId, lastOrdinal: ordinal });
  expect(page.messages.slice(0, -1)).toEqual(before.messages);
  const last = page.messages.at(-1);
  if (!last) throw new Error('The assistant append is missing from the served page.');
  expect(last).toMatchObject({ ordinal, message: { type: 'assistant-message', content } });
  expect(liveRows(fixture, chatId, cursor)).toEqual([{ chatId, transcriptViewId, ...last }]);
}

async function waitForApprovalOutcome(
  fixture: IntegrationFixture,
  responsePath: string,
  chatId: string,
  eventCursor: number,
): Promise<
  | { kind: 'denied'; response: unknown }
  | { kind: 'misrouted'; event: ServerWsMessage }
> {
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    try {
      return {
        kind: 'denied',
        response: JSON.parse(await readFile(responsePath, 'utf8')) as unknown,
      };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    const event = fixture.client.eventsSince(eventCursor).find((candidate) => (
      candidate.type === 'chat-transient-feed-mutation'
      && candidate.chatId === chatId
      && candidate.mutation.kind === 'upsert'
    ));
    if (event) return { kind: 'misrouted', event };
    await Bun.sleep(10);
  }
  throw new Error(`Codex did not deny or publish a permission for ${chatId}: ${responsePath}`);
}

async function waitForPath(path: string): Promise<void> {
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    try {
      await access(path);
      return;
    } catch {
      await Bun.sleep(10);
    }
  }
  throw new Error(`Timed out waiting for ${path}`);
}

async function pathExists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

async function waitForJson(path: string): Promise<unknown> {
  await waitForPath(path);
  return JSON.parse(await readFile(path, 'utf8')) as unknown;
}

function transientPermissionControl(
  serverInstanceId: string,
  chatId: string,
  row: {
    readonly runId: string;
    readonly permissionOccurrenceId: string;
  },
) {
  return {
    serverInstanceId,
    chatId,
    runId: row.runId,
    permissionOccurrenceId: row.permissionOccurrenceId,
  };
}

function chatRows(events: readonly ServerWsMessage[], chatId: string) {
  return events.flatMap((event) => (
    event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []
  ));
}

function messageIdentity(entry: {
  readonly message: { readonly type: string; readonly content?: unknown };
}): [string, unknown] {
  return [entry.message.type, entry.message.content ?? null];
}
