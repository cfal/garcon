import { describe, expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import type { ForkChatResponse, ForkRunCommandResponse } from '../../../contract/chat-command-contracts.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import {
  withCliFixture,
  cliConfigDir,
  cliConnectionArguments,
  cliRuntime,
  spawnCli,
  type IntegrationFixture,
} from '../../support/cli-fixture.js';
import { invokeCliProbe } from '../../support/ipc-cli-probe.js';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));
const WORKSPACE = 'cli-fork';

async function runCli(fixture: IntegrationFixture, arguments_: readonly string[]) {
  const child = spawnCli([...cliConnectionArguments(fixture), ...arguments_], {
    cwd: REPO_ROOT,
    env: cliEnvironment(),
    stdout: 'pipe',
    stderr: 'pipe',
  });
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { exitCode, stdout, stderr };
}

describe('garcon-cli fork', () => {
  test('creates bare and prompted forks through the atomic server contracts', async () => {
    await withCliFixture('garcon-cli-fork', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const source = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'cli-fork-source',
        projectPath: fixture.executionDirs.project,
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, source.turnId);
      const sourceTranscript = await fixture.client.getMessages(sourceChatId);

      const bare = await runCli(fixture, ['fork', sourceChatId, '--json']);
      expect(bare).toMatchObject({ exitCode: 0, stderr: '' });
      const bareJson = JSON.parse(bare.stdout);
      expect(bareJson).toMatchObject({
        schemaVersion: 2,
        command: 'fork',
        workspace: WORKSPACE,
        sourceChatId,
        chat: {
          parentChatId: null,
          lineage: {
            sourceChatId,
            kind: 'fork',
            transcriptViewId: sourceTranscript.transcriptViewId,
            ordinal: sourceTranscript.lastOrdinal,
          },
        },
      });
      expect(userContents((await fixture.client.getMessages(bareJson.chat.id)).messages))
        .toEqual(['cli-fork-source']);

      const synchronous = await runCli(fixture, [
        'fork', sourceChatId, '--json', 'cli-fork-synchronous',
      ]);
      expect(synchronous).toMatchObject({ exitCode: 0, stderr: '' });
      const synchronousJson = JSON.parse(synchronous.stdout);
      expect(synchronousJson).toMatchObject({
        schemaVersion: 2,
        command: 'fork',
        sourceChatId,
        receipt: {
          commandType: 'fork-run',
          chatId: synchronousJson.chat.id,
          turnId: synchronousJson.turnReceipt.turnId,
          status: 'accepted',
        },
        parentChatId: null,
        lineage: { sourceChatId, kind: 'fork' },
        turnReceipt: {
          state: 'completed',
          chatId: synchronousJson.chat.id,
          output: {
            availability: 'available',
            completeness: 'complete',
            text: expect.stringContaining('cli-fork-synchronous'),
          },
        },
      });
      expect(userContents((await fixture.client.getMessages(synchronousJson.chat.id)).messages))
        .toEqual(['cli-fork-source', 'cli-fork-synchronous']);

      const held = fixture.fakeProviders.openAi.holdNext({});
      const asynchronous = await runCli(fixture, [
        'fork-async', sourceChatId, '--json', 'cli-fork-asynchronous',
      ]);
      expect(asynchronous).toMatchObject({ exitCode: 0, stderr: '' });
      const asynchronousJson = JSON.parse(asynchronous.stdout);
      expect(asynchronousJson).toMatchObject({
        schemaVersion: 2,
        command: 'fork-async',
        sourceChatId,
        receipt: {
          commandType: 'fork-run',
          chatId: asynchronousJson.chat.id,
          status: 'accepted',
        },
        parentChatId: null,
        lineage: { sourceChatId, kind: 'fork' },
      });
      expect(asynchronousJson).not.toHaveProperty('turnReceipt');
      await held.received;
      expect((await fixture.client.listChats()).sessions.find(
        (entry) => entry.id === asynchronousJson.chat.id,
      )).toMatchObject({ isProcessing: true });
      held.releaseEcho();
      await fixture.client.waitForTurnTerminal(
        asynchronousJson.chat.id,
        asynchronousJson.receipt.turnId,
      );
      expect(assistantContents(
        (await fixture.client.getMessages(asynchronousJson.chat.id)).messages,
      ).some((content) => content.includes('cli-fork-asynchronous'))).toBeTrue();
    }, { namedWorkspace: WORKSPACE });
  }, 60_000);
});

test('fork and fork-run preserve the request boundary through CLI IPC', async () => {
  await withCliFixture('garcon-cli-fork-request-boundary', async (fixture) => {
    const { client } = fixture;
    const sourceChatId = fixture.newChatId();
    const source = await client.startDirectChat({
      chatId: sourceChatId,
      content: 'Synthetic source',
      projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi,
    });
    await client.waitForTurnTerminal(sourceChatId, source.turnId);
    const sourceTranscript = await client.getMessages(sourceChatId);
    const expectedExecutor = (await client.getChatSnapshot(sourceChatId)).chat.executorId ?? 'local';
    const role = cliRuntime(fixture);

    const invoke = <T>(runtime: typeof role, operation: 'raw-fork' | 'raw-fork-run', body: object) =>
      invokeCliProbe<{ status: number; body: T }>(
        cliConfigDir(fixture, runtime), runtime, operation, { body: JSON.stringify(body) },
      );
    const fork = { sourceChatId, chatId: fixture.newChatId(), allowHandoffFork: true };
    const run = {
      ...fork,
      chatId: fixture.newChatId(),
      clientRequestId: 'synthetic-fork-request',
      clientMessageId: 'synthetic-fork-message',
      command: 'Synthetic fork prompt',
    };
    const image = {
      data: 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/f1sAAAAASUVORK5CYII=',
      name: 'fixture.png',
      mimeType: 'image/png',
    };
    for (const [operation, body, field] of [
      ['raw-fork', { ...fork, upToOrdinal: -1, transcriptViewId: sourceTranscript.transcriptViewId }, 'upToOrdinal'],
      ['raw-fork-run', { ...run, command: 5, images: [image] }, 'command'],
    ] as const) {
      const direct = await invoke('controller', operation, body);
      expect(direct).toMatchObject({
        status: 400,
        body: { success: false, errorCode: 'VALIDATION_FAILED', retryable: false, error: expect.stringContaining(field) },
      });
      if (role === 'executor') {
        expect(await invoke(role, operation, body)).toEqual(direct);
      }
      expect((await client.listChats()).sessions.some((entry) => entry.id === body.chatId)).toBe(false);
    }

    const bare = await invoke<ForkChatResponse>(role, 'raw-fork', fork);
    expect(bare).toMatchObject({
      status: 200,
      body: {
        success: true,
        chat: {
          id: fork.chatId,
          lineage: { sourceChatId, kind: 'fork', ordinal: sourceTranscript.lastOrdinal },
        },
      },
    });

    expect(bare.body.chat.executorId ?? 'local').toBe(expectedExecutor);

    const started = await invoke<ForkRunCommandResponse>(role, 'raw-fork-run', run);
    expect(started).toMatchObject({
      status: 202,
      body: {
        chatId: run.chatId,
        clientRequestId: run.clientRequestId,
        chat: { id: run.chatId, lineage: { sourceChatId, kind: 'fork' } },
      },
    });
    expect(started.body.chat.executorId ?? 'local').toBe(expectedExecutor);
    await client.waitForTurnTerminal(run.chatId, started.body.turnId);
    expect(userContents((await client.getMessages(run.chatId)).messages))
      .toEqual(['Synthetic source', run.command]);
  });
}, 90_000);
