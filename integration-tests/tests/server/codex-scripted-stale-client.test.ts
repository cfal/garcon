import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents } from '../../support/chat-assertions.js';
import {
  codexAssistantMessage,
  codexCollaborationCall,
  codexFinalAnswerMessage,
} from '../../support/fake-codex-model.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, reloadFromNativeHistory } from '../../support/live-agent.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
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
        const thread = async (chatId: string) => {
          const chat = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'codex' });
          if (typeof chat.agentSessionId !== 'string') throw new Error('Missing Codex thread identity');
          return chat.agentSessionId;
        };
        const cursor = fixture.client.markEvents();
        const staleChat = fixture.newChatId();
        const stale = await start(staleChat, 'Spawn the scripted worker and finish without waiting for it.');
        await child.requested;
        expect((await fixture.client.waitForTurnTerminal(staleChat, stale.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');
        const staleThread = await thread(staleChat);
        const oldView = (await fixture.client.getMessages(staleChat)).transcriptViewId;
        await reloadFromNativeHistory(fixture, staleChat);
        const reloaded = await fixture.client.getMessages(staleChat);
        expect(reloaded.transcriptViewId).not.toBe(oldView);

        const liveChat = fixture.newChatId();
        const live = await start(liveChat, livePrompt);
        await peer.requested;
        const liveThread = await thread(liveChat);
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
