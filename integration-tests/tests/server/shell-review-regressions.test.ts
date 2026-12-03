import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { TranscriptExportResponse } from '../../../contract/chat-export-contracts.js';
import type { ScheduledPromptsMutationResponse } from '../../../contract/scheduled-prompts.js';
import type { ChatActivityUpdatedMessage } from '../../../contract/ws-events.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { executionBackend as selectedExecutionBackend } from '../../support/execution-backend.js';
import { waitForReloadIdleActivity } from '../../support/reload-activity-barrier.js';

for (const executionBackend of [selectedExecutionBackend()]) {
  test(`Shell cwd settlement failure remains visible after controller restart (${executionBackend})`, async () => {
    await withIntegrationFixture(`shell-cwd-diagnostic-${executionBackend}`, async fixture => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const started = await client.startChat({
        chatId, agentId: 'shell', model: 'sh', projectPath: executionDirs.project,
        permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        command: 'cd "$HOME"',
      });
      const terminal = await client.waitForTurnTerminal(chatId, started.turnId);
      expect(terminal.type).toBe('agent-run-failed');
      if (terminal.type !== 'agent-run-failed') throw new Error('Expected cwd settlement failure');
      expect(terminal.error).toContain('working directory is unavailable');
      await client.waitForProcessing(chatId, false);
      const before = (await client.getMessages(chatId)).messages;
      expect(before.filter(row => row.message.type === 'transcript-notice' && row.message.content === terminal.error))
        .toHaveLength(1);
      expect(before.find(row => row.message.type === 'command-result')?.message).toMatchObject({
        result: { outcome: 'finished', exitCode: 0, capture: 'complete' },
      });
      expect((await client.listChats()).sessions.find(chat => chat.id === chatId)?.projectPath).toBe(executionDirs.project);
      await fixture.restartGarcon();
      expect((await fixture.client.getMessages(chatId)).messages).toEqual(before);
      const exported = await fixture.client.get<TranscriptExportResponse>(
        `/api/v1/chats/export?chatId=${chatId}&format=markdown`,
      );
      expect(exported.document).toContain(terminal.error);
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test.each([
    { name: 'plain', presentation: undefined },
    { name: 'styled', presentation: { origin: 'cli', style: 'notice', title: 'Synthetic command', disclosure: 'collapsed' } },
    { name: 'collapsed', presentation: { origin: 'cli', disclosure: 'collapsed' } },
  ] as const)(`Shell native Reload retains $name submission identity (${executionBackend})`, async ({ presentation }) => {
    await withIntegrationFixture(`shell-reload-identity-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const clientMessageId = crypto.randomUUID();
      const command = 'printf x >> side-effects';
      const initial = await client.startChat({
        chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
        permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId, command,
        userMessagePresentation: presentation,
      });
      expect((await client.waitForTurnTerminal(chatId, initial.turnId)).type).toBe('agent-run-finished');
      await client.waitForProcessing(chatId, false);
      const sideEffects = join(fixture.executionDirs.project, 'side-effects');
      expect(await readFile(sideEffects, 'utf8')).toBe('x');

      for (let reload = 0; reload < 2; reload += 1) {
        const reloadCursor = client.markEvents();
        await client.reloadChat(chatId);
        const beforeRetry = await client.getMessages(chatId);
        const input = beforeRetry.messages.find(row => row.message.type === 'user-message')?.message;
        expect(input?.type === 'user-message' ? input.presentation : null).toEqual(presentation);
        if (process.env.GARCON_TEST_TRACE_DIR) {
          await waitForReloadIdleActivity(client, chatId, reloadCursor);
        }
        const retry = await client.runChat({
          chatId, clientRequestId: crypto.randomUUID(), clientMessageId, command, userMessagePresentation: presentation,
        });
        expect(retry.status).toBe('duplicate');
        expect((await client.getMessages(chatId)).messages).toEqual(beforeRetry.messages);
        expect(await readFile(sideEffects, 'utf8')).toBe('x');
        const conflicts = [
          { command: 'printf y >> side-effects', userMessagePresentation: presentation },
          ...(presentation ? [{ command }] : []),
        ];
        for (const conflict of conflicts) {
          const conflictCursor = client.markEvents();
          expect(await rejectionOf(client.runChat({
            chatId, clientRequestId: crypto.randomUUID(), clientMessageId, ...conflict,
          }))).toMatchObject({ status: 409, body: { errorCode: 'IDEMPOTENCY_CONFLICT' } });
          if (process.env.GARCON_TEST_TRACE_DIR) {
            const idle = await client.waitForProcessing(chatId, false, { afterIndex: conflictCursor });
            await client.waitForEvent(
              (event): event is ChatActivityUpdatedMessage =>
                event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === null,
              'conflicting retry activity settled', { afterIndex: client.events().lastIndexOf(idle) + 1 },
            );
          }
        }
      }
    }, { executionBackend });
  }, 60_000);

  test(`Shell source, cwd failure, and incomplete export regressions (${executionBackend})`, async () => {
    await withIntegrationFixture(`shell-review-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const start = (command: string, chatId = fixture.newChatId()) => client.startChat({
          chatId, agentId: 'shell', model: 'bash', projectPath: fixture.executionDirs.project,
          permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
          origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command,
      });
      const titlePrefix = '#' + 'x'.repeat(98);
      const initial = await start(titlePrefix + '\u{1f600}\nprintf "%s|%s|%s" "$#" "${1-unset}" "${2-unset}"');
      expect((await client.waitForTurnTerminal(initial.chatId, initial.turnId)).type).toBe('agent-run-finished');
      await client.waitForProcessing(initial.chatId, false);
      expect((await client.getMessages(initial.chatId)).messages.some(row =>
        row.message.type === 'command-output' && row.message.content.endsWith('0|unset|unset'))).toBe(true);

      const corrupted = await client.runChat({ chatId: initial.chatId,
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        command: 'touch ready; while [ ! -e release ]; do sleep 0.01; done; report="$(dirname "${BASH_SOURCE[0]}")/cwd"; rm "$report"; mkfifo "$report"; exit 0',
      });
      const readyPath = join(fixture.executionDirs.project, 'ready');
      const deadline = Date.now() + 5000;
      while (!await Bun.file(readyPath).exists() && Date.now() < deadline) await Bun.sleep(10);
      expect(await Bun.file(readyPath).exists()).toBe(true);
      await client.enqueueNew(initial.chatId, 'touch must-not-run');
      await writeFile(join(fixture.executionDirs.project, 'release'), '');
      expect((await client.waitForTurnTerminal(initial.chatId, corrupted.turnId)).type).toBe('agent-run-failed');
      await client.waitForProcessing(initial.chatId, false);
      expect((await client.getExecutionControl(initial.chatId)).queue).toMatchObject({
        pause: { kind: 'turn-failed' }, entries: [expect.anything()],
      });
      expect(await Bun.file(join(fixture.executionDirs.project, 'must-not-run')).exists()).toBe(false);
      expect((await client.listChats()).sessions.find(chat => chat.id === initial.chatId)?.projectPath)
        .toBe(fixture.executionDirs.project);

      const incomplete = await start('/md printf "# incomplete heading"; sleep 5 &');
      expect((await client.waitForTurnTerminal(incomplete.chatId, incomplete.turnId)).type).toBe('agent-run-failed');
      await client.waitForProcessing(incomplete.chatId, false);
      const output = (await client.getMessages(incomplete.chatId)).messages.find(row =>
        row.message.type === 'command-output' && row.message.channel === 'stdout')?.message;
      const stdout = output?.type === 'command-output' ? output.content : undefined;
      expect(stdout).toEndWith('# incomplete heading');
      const exported = await client.get<TranscriptExportResponse>(
        `/api/v1/chats/export?chatId=${incomplete.chatId}&format=markdown&exclude=diagnostics`,
      );
      expect(exported.document).toContain('```text\n' + stdout + '\n```');
      await client.reloadChat(incomplete.chatId);
      const reloaded = await client.get<TranscriptExportResponse>(
        `/api/v1/chats/export?chatId=${incomplete.chatId}&format=markdown`,
      );
      expect(reloaded.document).toContain('```text\n' + stdout + '\n```');

      const malformedId = fixture.newChatId();
      expect(await rejectionOf(start(JSON.parse('"touch must-not-execute; # \\ud800"'), malformedId)))
        .toMatchObject({ status: 422, body: { errorCode: 'INVALID_SETTINGS', retryable: false } });
      expect((await client.waitForTurnTerminal(malformedId)).type).toBe('agent-run-failed');
      expect((await client.listChats()).sessions.some(chat => chat.id === malformedId)).toBe(false);
      expect(await Bun.file(join(fixture.executionDirs.project, 'must-not-execute')).exists()).toBe(false);
    }, { executionBackend });
  }, 60_000);
}

test('existing-chat schedules survive cold controller startup without remote inventory', async () => {
  await withIntegrationFixture('shell-offline-schedule', async fixture => {
    const chatId = fixture.newChatId();
    const initial = await fixture.client.startChat({ chatId, agentId: 'shell', model: 'sh',
      projectPath: fixture.executionDirs.project, permissionMode: 'default', thinkingMode: 'none',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} }, origin: 'interactive',
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: 'true' });
    await fixture.client.waitForTurnTerminal(chatId, initial.turnId);
    await fixture.client.waitForProcessing(chatId, false);
    const remote = await fixture.client.post<{ id: string }>('/api/v1/executors', {
      label: 'Synthetic offline executor', direction: 'executor-connects', noTls: true,
    });
    await fixture.restartGarcon({ beforeStart: async () => {
      // Seeds a durable remote chat before any inventory can arrive at the replacement controller.
      const path = join(fixture.dirs.workspace, 'chats.json');
      const registry = JSON.parse(await readFile(path, 'utf8'));
      registry.sessions[chatId].executorId = remote.id;
      await writeFile(path, JSON.stringify(registry));
    } });
    const { client } = fixture;
    const definition = { schedule: { type: 'once' as const, runAtUtc: '2099-01-01T00:00:00.000Z' },
      target: { type: 'existing-chat' as const, chatId, busyBehavior: 'queue' as const },
      prompt: '  /usr/bin/printf "{{chat_id}}"  \n' };
    const created = await client.createScheduledPrompt({ expectedRevision: (await client.getScheduledPrompts()).revision,
      scheduledPrompt: definition });
    expect(created.snapshot.prompts[0]?.prompt).toBe(definition.prompt);
    const edited = await client.put<ScheduledPromptsMutationResponse>('/api/v1/scheduled-prompts', {
      id: created.snapshot.prompts[0]!.id, expectedRevision: created.snapshot.revision,
      scheduledPrompt: { ...definition, prompt: `${definition.prompt}\n` },
    });
    expect(edited.snapshot.prompts[0]?.prompt).toBe(`${definition.prompt}\n`);
  });
}, 60_000);
