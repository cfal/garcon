import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents } from '../../support/chat-assertions.js';
import {
  codexAssistantMessage,
  codexCollaborationCall,
  codexFinalAnswerMessage,
} from '../../support/fake-codex-model.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, reloadFromNativeHistory } from '../../support/live-agent.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { droppedTranscriptSinkWarnings } from '../../support/transcript-sink-warnings.js';

async function observe<T>(description: string, read: () => Promise<T | undefined>): Promise<T> {
  const deadline = performance.now() + 30_000;
  while (performance.now() < deadline) {
    const value = await read();
    if (value !== undefined) return value;
    await Bun.sleep(25);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

async function codexThread(fixture: IntegrationFixture, chatId: string): Promise<string> {
  const chat = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'codex' });
  if (typeof chat.agentSessionId !== 'string') throw new Error('Missing Codex thread identity');
  return chat.agentSessionId;
}

test('a pinned Codex client drops a late publish after Reload without failing its peer', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const serverEnvironment = { ...environment.serverEnvironment };
  const protocol = createLiveCodexProtocolProbe(serverEnvironment);
  const childPrompt = 'Complete the synthetic held child work.';
  const childReply = 'Synthetic late child reply';
  const livePrompt = 'Complete the synthetic peer work.';
  const liveReply = 'Synthetic healthy peer reply';
  const requested = (prompt: string) => (request: { body: unknown }) =>
    JSON.stringify(request.body).includes(prompt);
  environment.model.scriptTurn([
    codexCollaborationCall('spawn_worker', 'spawn_agent', {
      message: childPrompt, task_name: 'worker', fork_turns: 'none',
    }),
  ]);
  const child = environment.model.scriptHeldTurnMatching('held child', (request) => (
    requested(childPrompt)(request)
    && !request.functionCallOutputs.some((output) => output.callId === 'spawn_worker')
  ), [
    codexFinalAnswerMessage(childReply),
  ]);
  environment.model.scriptTurnMatching('parent continuation', (request) => (
    request.functionCallOutputs.some((output) => output.callId === 'spawn_worker')
  ), [codexAssistantMessage('Synthetic root finished')]);
  const peer = environment.model.scriptHeldTurnMatching('held peer', requested(livePrompt), [
    codexAssistantMessage(liveReply),
  ]);

  try {
    await withIntegrationFixture('codex-scripted-stale-client', async (fixture) => {
      try {
        const start = (chatId: string, command: string) => fixture.client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.dirs.project, command, permissionMode: 'bypassPermissions',
        }));
        const cursor = fixture.client.markEvents();
        const staleChat = fixture.newChatId();
        const stale = await start(staleChat, 'Spawn the scripted worker and finish without waiting for it.');
        await child.requested;
        expect((await fixture.client.waitForTurnTerminal(staleChat, stale.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');
        const staleThread = await codexThread(fixture, staleChat);
        const oldView = (await fixture.client.getMessages(staleChat)).transcriptViewId;
        await reloadFromNativeHistory(fixture, staleChat);
        const reloaded = await fixture.client.getMessages(staleChat);
        expect(reloaded.transcriptViewId).not.toBe(oldView);

        const liveChat = fixture.newChatId();
        const live = await start(liveChat, livePrompt);
        await peer.requested;
        const liveThread = await codexThread(fixture, liveChat);
        expect(liveThread).not.toBe(staleThread);
        const pids = await observe('both native Codex clients', async () => {
          const clients = await protocol.readTurnClients();
          const stalePid = clients.get(staleThread);
          const livePid = clients.get(liveThread);
          return stalePid === undefined || livePid === undefined ? undefined : [stalePid, livePid];
        });
        expect(pids[0]).not.toBe(pids[1]);
        const logCursor = fixture.executionLogs.length;
        child.release();
        await observe('rejected stale publish from the real Codex client', async () =>
          droppedTranscriptSinkWarnings(fixture.executionLogs.slice(logCursor), 'codex')
            .find((fields) => fields.chatId === staleChat && fields.eventType === 'rows'));
        expect(fixture.client.eventsSince(cursor).some((event) => (
          event.type === 'agent-run-failed' && event.chatId === liveChat
        ))).toBe(false);
        expect((await fixture.client.getMessages(staleChat)).messages).toEqual(reloaded.messages);

        peer.release();
        expect((await fixture.client.waitForTurnTerminal(liveChat, live.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');
        expect(assistantContents((await fixture.client.getMessages(liveChat)).messages)).toEqual([liveReply]);
        expect(fixture.executionLogs.slice(logCursor).join('\n')).not.toContain(childReply);
        environment.model.assertSettled();
      } finally {
        child.release();
        peer.release();
      }
    }, {
      serverEnvironment,
      prepareWorkspace: async (directories) => {
        await environment.prepareWorkspace(directories, { multiAgentVersion: 'v2' });
        await protocol.prepareWorkspace(directories);
        const settings = join(directories.home, '.codex', 'config.toml');
        const config = Bun.TOML.parse(await readFile(settings, 'utf8')) as { features: Record<string, boolean> };
        config.features.multi_agent_v2 = true;
        config.features.wake_on_agent_messages = true;
        await writeFile(settings, Bun.TOML.stringify(config));
      },
    });
  } finally {
    await environment.dispose();
  }
}, 120_000);

test('[TLV5-L07.04-CODEX-SCRIPTED-01] [TLV5-L07.10-CODEX-SCRIPTED-01] keeps an addressed Codex turn live while retiring other pinned clients', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const serverEnvironment = { ...environment.serverEnvironment };
  const protocol = createLiveCodexProtocolProbe(serverEnvironment);
  const reply = 'Synthetic equal Codex reply';
  const continuation = 'Synthetic surviving Codex continuation';
  const prompts = ['Synthetic live peer', ...Array.from({ length: 4 }, (_, index) => `Synthetic retiring source ${index}`)];
  const holds = prompts.map(prompt => environment.model.scriptHeldTurnMatching(
    prompt, request => request.lastUserText === prompt, [codexAssistantMessage(reply)],
  ));
  environment.model.scriptTurnMatching(
    continuation, request => request.lastUserText === continuation, [codexAssistantMessage(continuation)],
  );

  try {
    await withIntegrationFixture('codex-scripted-retire', async fixture => {
      try {
        async function start(index: number) {
          const chatId = fixture.newChatId();
          const cursor = fixture.client.markEvents();
          const turn = await fixture.client.startChat(liveCodexStartRequest({
            chatId, projectPath: fixture.executionDirs.project, command: prompts[index]!,
            permissionMode: 'bypassPermissions',
          }));
          const hold = holds[index]!;
          await hold.requested;
          const threadId = await codexThread(fixture, chatId);
          const pid = await observe(`turn on ${threadId}`, async () => (await protocol.readTurnClients()).get(threadId));
          return { chatId, cursor, hold, turnId: turn.turnId, threadId, pid };
        }

        async function finish(source: Awaited<ReturnType<typeof start>>) {
          source.hold.release();
          expect((await fixture.client.waitForTurnTerminal(source.chatId, source.turnId, {
            afterIndex: source.cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
          })).type).toBe('agent-run-finished');
          const page = await fixture.client.getMessages(source.chatId);
          const rows = page.messages.filter(row => row.message.type === 'assistant-message');
          expect(assistantContents(rows)).toEqual([reply]);
          const address = { chatId: source.chatId, viewId: page.transcriptViewId, ordinal: rows[0]!.ordinal };
          const published = fixture.client.eventsSince(source.cursor).flatMap(event => (
            event.type === 'chat-messages' && event.chatId === source.chatId
              ? event.messages.filter(row => row.message.type === 'assistant-message').map(row => ({
                  chatId: event.chatId, viewId: event.transcriptViewId, ordinal: row.ordinal,
                }))
              : []
          ));
          expect(published).toEqual([address]);
          return address;
        }

        const peer = await start(0);
        const peerBefore = await fixture.client.getMessages(peer.chatId);
        const retired = new Map<number, number>();
        const addresses = [];
        for (let index = 1; index < holds.length; index += 1) {
          const source = await start(index);
          expect(source.pid).not.toBe(peer.pid);
          expect(source.threadId).not.toBe(peer.threadId);
          expect(retired.has(source.pid)).toBe(false);
          addresses.push(await finish(source));
          expect(await fixture.client.getMessages(peer.chatId)).toEqual(peerBefore);
          expect((await protocol.readClientExits()).has(source.pid)).toBe(false);

          expect(await fixture.client.deleteChat(source.chatId)).toEqual({ success: true });
          const code = await observe(`exit of ${source.pid} after deletion`, async () => (await protocol.readClientExits()).get(source.pid));
          expect(code).toBe(0);
          retired.set(source.pid, code);
          expect(await protocol.readClientExits()).toEqual(retired);
          expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([peer.chatId]);
        }
        const address = await finish(peer);
        expect(addresses.map(entry => entry.ordinal)).toEqual(addresses.map(() => address.ordinal));
        expect(new Set([...addresses.map(entry => entry.viewId), address.viewId]).size).toBe(holds.length);

        const resumed = await fixture.client.runChat(liveCodexRunRequest({
          chatId: peer.chatId, command: continuation, permissionMode: 'bypassPermissions',
        }));
        expect((await fixture.client.waitForTurnTerminal(peer.chatId, resumed.turnId, {
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');
        expect((await protocol.readTurnClients()).get(peer.threadId)).toBe(peer.pid);
        expect(assistantContents((await fixture.client.getMessages(peer.chatId)).messages)).toEqual([reply, continuation]);
        expect(await protocol.readClientExits()).toEqual(retired);
        environment.model.assertSettled();
      } finally {
        for (const hold of holds) hold.release();
      }
    }, {
      serverEnvironment,
      async prepareWorkspace(directories) {
        await environment.prepareWorkspace(directories);
        await protocol.prepareWorkspace(directories);
      },
    });
  } finally {
    for (const hold of holds) hold.release();
    await environment.dispose();
  }
}, 120_000);
