import { describe, expect, test } from 'bun:test';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, readdir, unlink, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createCodexRolloutFileName } from '../../support/codex-rollout-filename.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { restartWithImportedChat } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';

async function forkAtPrompt(fixture: IntegrationFixture, sourceChatId: string, transcriptViewId: string, upToOrdinal: number) {
  const point = { sourceChatId, chatId: fixture.newChatId(), transcriptViewId, upToOrdinal };
  expect(await rejectionOf(fixture.client.forkChat(point))).toMatchObject({
    status: 409,
    body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', retryable: true },
  });
  return fixture.client.forkChat({ ...point, allowHandoffFork: true });
}

describe('Codex history modes', () => {
  test('falls back to a frozen point fork when paginated native history cannot fork', async () => {
    const sourceChatId = String(Date.now() * 1_000 + 1);
    const sourceAgentSessionId = randomUUID();
    let sourceNativePath = '';
    let callLogPath = '';
    const serverEnvironment = {
      GARCON_CODEX_CLI: fileURLToPath(new URL(
        '../../support/fake-codex-app-server.ts',
        import.meta.url,
      )),
      PATH: `${dirname(process.execPath)}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`,
      INTEGRATION_CODEX_THREAD_ID: sourceAgentSessionId,
      INTEGRATION_CODEX_NATIVE_PATH: '',
      INTEGRATION_CODEX_HISTORY_FIXTURE: '1',
      INTEGRATION_CODEX_CALL_LOG: '',
    };

    await withIntegrationFixture('codex-paginated-full-fork', async (fixture) => {
      await seedChat(fixture, sourceChatId, sourceAgentSessionId, sourceNativePath);
      const messages = await fixture.client.getMessages(sourceChatId);
      expect(messages.messages.map((entry) => (
        entry.message.type === 'user-message' || entry.message.type === 'assistant-message'
          ? entry.message.content
          : entry.message.type
      ))).toEqual([
        'paginated prompt',
        'paginated answer',
      ]);
      const sourceBefore = await readFile(sourceNativePath, 'utf8');
      const targetChatId = fixture.newChatId();
      const wholeFork = await fixture.client.forkChat({ sourceChatId, chatId: targetChatId });
      expect(wholeFork.chat.id).toBe(targetChatId);
      expect((await fixture.client.getMessages(targetChatId)).messages.map((entry) => (
        entry.message.type === 'user-message' || entry.message.type === 'assistant-message'
          ? entry.message.content
          : entry.message.type
      ))).toEqual(['paginated prompt', 'paginated answer']);

      const pointFork = await forkAtPrompt(fixture, sourceChatId, messages.transcriptViewId, messages.messages[0]!.ordinal);
      const pointTargetChatId = pointFork.chat.id;
      expect((await fixture.client.getMessages(pointTargetChatId)).messages.map((entry) => (
        entry.message.type === 'user-message' || entry.message.type === 'assistant-message'
          ? entry.message.content
          : entry.message.type
      ))).toEqual(['paginated prompt']);
      expect(await readFile(sourceNativePath, 'utf8')).toBe(sourceBefore);

      const registry = JSON.parse(
        await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'),
      ) as { sessions: Record<string, unknown> };
      expect(registry.sessions[targetChatId]).toBeDefined();
      expect(registry.sessions[pointTargetChatId]).toBeDefined();
      expect(registry.sessions[sourceChatId]).not.toHaveProperty('nextForkOrdinal');
      expect(pointFork.chat.title).not.toBe(wholeFork.chat.title);
      const sessionDirectory = dirname(sourceNativePath);
      const sessionFiles = (await readdir(sessionDirectory)).filter((name) => name.endsWith('.jsonl'));
      expect(sessionFiles).toEqual([sourceNativePath.split('/').at(-1)!]);
      expect(await readFile(callLogPath, 'utf8')).toBe('thread/fork\n');
    }, {
      serverEnvironment,
      async prepareWorkspace(directories) {
        sourceNativePath = join(
          directories.home,
          '.codex',
          'sessions',
          '2026',
          '07',
          '20',
          `rollout-${sourceAgentSessionId}.jsonl`,
        );
        serverEnvironment.INTEGRATION_CODEX_NATIVE_PATH = sourceNativePath;
        callLogPath = join(directories.root, 'codex-calls.log');
        serverEnvironment.INTEGRATION_CODEX_CALL_LOG = callLogPath;
        await mkdir(dirname(sourceNativePath), { recursive: true });
        const timestamp = '2026-07-20T00:00:00.000Z';
        await writeFile(sourceNativePath, `${JSON.stringify({
          timestamp,
          type: 'session_meta',
          payload: {
            id: sourceAgentSessionId,
            timestamp,
            cwd: directories.project,
            originator: 'codex_cli_rs',
            cli_version: '0.144.1',
            source: 'cli',
            model_provider: 'openai',
            history_mode: 'paginated',
            history_base: null,
          },
        })}\n`);
      },
    });
  });

  test('forks a paginated point natively through the turn named by its anchor identity', async () => {
    const sourceChatId = String(Date.now() * 1_000 + 2);
    const sourceAgentSessionId = randomUUID();
    let sourceNativePath = '';
    let forkParamsLogPath = '';
    const serverEnvironment = {
      GARCON_CODEX_CLI: fileURLToPath(new URL(
        '../../support/fake-codex-app-server.ts',
        import.meta.url,
      )),
      PATH: `${dirname(process.execPath)}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`,
      INTEGRATION_CODEX_THREAD_ID: sourceAgentSessionId,
      INTEGRATION_CODEX_NATIVE_PATH: '',
      INTEGRATION_CODEX_FORK_JSONL: '1',
      INTEGRATION_CODEX_FORK_PARAMS_LOG: '',
    };

    await withIntegrationFixture('codex-paginated-point-fork', async (fixture) => {
      await seedChat(fixture, sourceChatId, sourceAgentSessionId, sourceNativePath);
      const messages = await fixture.client.getMessages(sourceChatId);
      expect(messages.messages.map((entry) => (
        entry.message.type === 'user-message' || entry.message.type === 'assistant-message'
          ? entry.message.content
          : entry.message.type
      ))).toEqual([
        'first prompt',
        'first answer',
        'second prompt',
        'second answer',
      ]);
      const sourceBefore = await readFile(sourceNativePath, 'utf8');
      for (const index of [0, 2]) {
        const fork = await forkAtPrompt(fixture, sourceChatId, messages.transcriptViewId, messages.messages[index]!.ordinal);
        const child = await fixture.client.getMessages(fork.chat.id);
        expect(child.messages.map(row => row.message)).toEqual(messages.messages.slice(0, index + 1).map(row => row.message));
      }

      const targetChatId = fixture.newChatId();
      const pointFork = await fixture.client.forkChat({
        sourceChatId,
        chatId: targetChatId,
        transcriptViewId: messages.transcriptViewId,
        upToOrdinal: messages.messages[1]!.ordinal,
      });
      expect(pointFork.chat.id).toBe(targetChatId);
      expect((await fixture.client.getMessages(targetChatId)).messages.map((entry) => (
        entry.message.type === 'user-message' || entry.message.type === 'assistant-message'
          ? entry.message.content
          : entry.message.type
      ))).toEqual(['first prompt', 'first answer']);

      const registry = JSON.parse(
        await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'),
      ) as {
        sessions: Record<string, { agentSessionId?: string | null; nativeSession?: unknown }>
      };
      const forkedSessionId = registry.sessions[targetChatId]?.agentSessionId;
      expect(typeof forkedSessionId).toBe('string');
      expect(forkedSessionId).not.toBe(sourceAgentSessionId);
      const sessionDirectory = dirname(sourceNativePath);
      const sessionFiles = (await readdir(sessionDirectory)).filter((name) => name.endsWith('.jsonl'));
      expect(sessionFiles.length).toBe(2);

      const forkParams = (await readFile(forkParamsLogPath, 'utf8'))
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line) as Record<string, unknown>);
      expect(forkParams).toEqual([{
        threadId: sourceAgentSessionId,
        cwd: fixture.executionDirs.project,
        model: 'gpt-5.6-sol',
        serviceTier: 'default',
        ephemeral: false,
        excludeTurns: true,
        path: sourceNativePath,
        lastTurnId: 'turn-1',
        modelProvider: 'openai',
        sandbox: 'workspace-write',
        approvalPolicy: 'never',
        approvalsReviewer: 'user',
      }]);
      expect(await readFile(sourceNativePath, 'utf8')).toBe(sourceBefore);

      for (const rollout of ['empty', 'missing']) {
        if (rollout === 'empty') await writeFile(sourceNativePath, '');
        else await unlink(sourceNativePath);
        const handoff = await forkAtPrompt(fixture, sourceChatId, messages.transcriptViewId, messages.messages[0]!.ordinal);
        const child = await fixture.client.getMessages(handoff.chat.id);
        expect(child.messages.map(row => row.message)).toEqual([messages.messages[0]!.message]);
      }
    }, {
      serverEnvironment,
      async prepareWorkspace(directories) {
        sourceNativePath = join(
          directories.home,
          '.codex',
          'sessions',
          '2026',
          '07',
          '20',
          createCodexRolloutFileName(sourceAgentSessionId, new Date('2026-07-20T00:00:00.000Z')),
        );
        serverEnvironment.INTEGRATION_CODEX_NATIVE_PATH = sourceNativePath;
        forkParamsLogPath = join(directories.root, 'codex-fork-params.log');
        serverEnvironment.INTEGRATION_CODEX_FORK_PARAMS_LOG = forkParamsLogPath;
        await mkdir(dirname(sourceNativePath), { recursive: true });
        const timestamp = '2026-07-20T00:00:00.000Z';
        const turnMetadata = (turnId: string) => ({
          internal_chat_message_metadata_passthrough: { turn_id: turnId },
        });
        const userItem = (id: string, text: string, turnId: string) => JSON.stringify({
          timestamp,
          type: 'response_item',
          payload: {
            type: 'message',
            id,
            role: 'user',
            content: [{ type: 'input_text', text }],
            ...turnMetadata(turnId),
          },
        });
        const assistantItem = (id: string, text: string) => JSON.stringify({
          timestamp,
          type: 'response_item',
          payload: {
            type: 'message',
            id,
            role: 'assistant',
            content: [{ type: 'output_text', text }],
          },
        });
        await writeFile(sourceNativePath, [
          JSON.stringify({
            timestamp,
            type: 'session_meta',
            payload: {
              id: sourceAgentSessionId,
              timestamp,
              cwd: directories.project,
              originator: 'codex_cli_rs',
              cli_version: '0.144.1',
              source: 'cli',
              model_provider: 'openai',
              history_mode: 'paginated',
              history_base: null,
            },
          }),
          userItem('item-1', 'first prompt', 'turn-1'),
          assistantItem('item-2', 'first answer'),
          userItem('item-3', 'second prompt', 'turn-3'),
          assistantItem('item-4', 'second answer'),
          '',
        ].join('\n'));
      },
    });
  });
});

async function seedChat(fixture: IntegrationFixture, chatId: string, agentSessionId: string, nativePath: string): Promise<void> {
  await restartWithImportedChat(fixture, chatId, {
    agentId: 'codex', model: 'gpt-5.6-sol', agentSessionId,
    nativeSession: { ownerId: 'codex', schemaVersion: 1, value: { path: nativePath, agentSessionId } },
  });
}
