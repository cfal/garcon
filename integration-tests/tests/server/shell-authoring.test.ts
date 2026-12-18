import { expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { enableAgentScripts, scriptResult, waitForScriptOutcome } from '../../support/agent-scripts.js';
import type { ChatTitleUpdatedMessage } from '../../../contract/ws-events.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { executionBackend as selectedExecutionBackend } from '../../support/execution-backend.js';

for (const executionBackend of [selectedExecutionBackend()]) {
  test(`Shell uses configured automatic title generation (${executionBackend})`, async () => {
    await withIntegrationFixture(`shell-title-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const source = '  printf synthetic-title-output\n ';
      const title = fixture.fakeProviders.openAi.holdNext({});
      const cursor = client.markEvents();
      const started = await client.startChat({
        chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
        permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: source,
      });
      expect((await title.received).lastUserText).toContain(source.trim());
      title.releaseText('Synthetic automatic title');
      const updated = await client.waitForEvent(
        (event): event is ChatTitleUpdatedMessage => event.type === 'chat-title-updated' && event.chatId === chatId,
        'automatic Shell title', { afterIndex: cursor },
      );
      expect(updated).toMatchObject({ title: 'Synthetic automatic title' });
      expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      expect((await client.getMessages(chatId)).messages.find(row => row.message.type === 'user-message')?.message)
        .toMatchObject({ content: source, metadata: { contentMode: 'literal' } });
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(1);

      const before = (await client.getMessages(chatId)).messages.length;
      expect(await rejectionOf(client.runChat({ chatId, clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(), command: 'touch unsupported-attachment',
        images: [{ name: 'synthetic.png', mimeType: 'image/png', data: 'data:image/png;base64,YQ==' }],
      }))).toMatchObject({ status: 422, body: { errorCode: 'UNSUPPORTED_AGENT' } });
      expect((await client.getMessages(chatId)).messages).toHaveLength(before);
    }, { executionBackend, chatTitleEnabled: true });
  }, 60_000);
}

test('conversation starts trim execution input while exact retries preserve request identity', async () => {
  await withIntegrationFixture('conversation-start-normalization', async fixture => {
    const { client } = fixture;
    const source = '  Synthetic conversation input.\n ';
    const response = fixture.fakeProviders.openAi.holdNext({ lastUserText: source.trim() });
    const request = client.directStartRequest({ chatId: fixture.newChatId(),
      agent: fixture.directAgents.openAi, projectPath: fixture.executionDirs.project, content: source });
    const started = await client.startChat(request);
    expect((await response.received).lastUserText).toBe(source.trim());
    response.releaseText('Synthetic response.');
    await client.waitForTurnTerminal(started.chatId, started.turnId);
    expect((await client.getMessages(started.chatId)).messages.find(row => row.message.type === 'user-message')?.message)
      .toMatchObject({ content: source.trim() });
    expect(await client.startChat(request)).toMatchObject({ status: 'duplicate', turnId: started.turnId });
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(1);
  });
}, 30_000);

test('Shell permits explicit title generation, prose refinement, and scheduled chat ID templates', async () => {
  await withIntegrationFixture('shell-authoring', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const started = await client.startChat({
      chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
      permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      command: 'printf synthetic-output',
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await client.waitForProcessing(chatId, false);
    expect(fixture.fakeProviders.openAiResponses.requests()).toHaveLength(0);
    fixture.fakeProviders.openAiResponses.respondThinkingThenTextNext(
      { lastUserTextIncludes: 'synthetic-output' }, 'Synthetic command title',
    );
    expect(await client.generateChatTitle({ chatId, message: 'synthetic-output' }))
      .toMatchObject({ title: 'Synthetic command title' });

    const target = fixture.directAgents.openAi;
    await client.updateSettings({ ui: { promptRefinement: {
      executorId: client.executorId, agentId: target.agentId, model: target.provider.model,
      apiProviderId: target.provider.providerId, modelEndpointId: target.provider.endpointId,
      modelProtocol: target.provider.protocol, thinkingMode: 'none',
    } } });
    const refinement = fixture.fakeProviders.openAi.holdNext({ model: target.provider.model });
    const response = client.refinePrompt({ draft: 'echo draft-command', target: 'prompt' });
    expect((await refinement.received).lastUserText).toContain('echo draft-command');
    refinement.releaseText('Refined prose for deliberate editing.');
    expect(await response).toMatchObject({ refinedPrompt: 'Refined prose for deliberate editing.' });
    expect((await client.getMessages(chatId)).messages.filter(row => row.message.type === 'user-message')).toHaveLength(1);

    const schedules = await client.getScheduledPrompts();
    const runAt = Math.ceil((Date.now() + 10_000) / 60_000) * 60_000;
    const cursor = client.markEvents();
    await client.createScheduledPrompt({ expectedRevision: schedules.revision, scheduledPrompt: {
      schedule: { type: 'once', runAtUtc: new Date(runAt).toISOString() },
      target: { type: 'existing-chat', chatId, busyBehavior: 'queue' },
      prompt: '  printf "%s" {{chat_id}} > scheduled-id\n ',
    } });
    await client.waitForCommittedUserInput(chatId, `  printf "%s" ${chatId} > scheduled-id\n `,
      { afterIndex: cursor, timeoutMs: 90_000 });
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor });
    await client.waitForProcessing(chatId, false);
    expect(await readFile(join(fixture.executionDirs.project, 'scheduled-id'), 'utf8')).toBe(chatId);
  }, { chatTitleAgent: 'openAiResponses' });
}, 120_000);

test('scripts cannot start Shell tasks or resume or message a human-created Shell chat', async () => {
  await withIntegrationFixture('shell-automation', async fixture => {
    const { client } = fixture;
    await enableAgentScripts(fixture, { start_chat: 'allow', resume_chat: 'allow', change_target: 'allow', send_message: 'allow' });
    const shell = fixture.newChatId();
    const started = await client.startChat({
      chatId: shell, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
      permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      command: 'printf human > automated-task',
    });
    await client.waitForTurnTerminal(shell, started.turnId);
    await client.waitForProcessing(shell, false);
    const path = join(fixture.executionDirs.project, 'automated-task');
    expect(await readFile(path, 'utf8')).toBe('human');
    const before = await client.getMessages(shell);
    const parent = fixture.newChatId();
    const attempts = [
      ['Start', 'start_chat("printf started > automated-task", ref="shell-task", agent_id="shell", model="sh", title="Synthetic task")', 'PERMISSION_DENIED'],
      ['Resume', `resume_chat("${shell}", "printf resumed >> automated-task")`, 'CHILD_COMMAND_REFUSED'],
      ['Message', `send_message("${shell}", "printf sent >> automated-task")`, 'DELIVERY_REFUSED'],
    ] as const;
    for (const [index, [action, call, code]] of attempts.entries()) {
      const content = `${action} the synthetic Shell task.`;
      const source = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
      const acknowledgment = fixture.fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const cursor = client.markEvents();
      const input = { chatId: parent, agent: fixture.directAgents.openAi, content };
      const turn = index === 0
        ? await client.startDirectChat({ ...input, projectPath: fixture.executionDirs.project })
        : await client.runDirectChat(input);
      await source.received;
      source.releaseText(`<garcon-script>return ${call}</garcon-script>`);
      await client.waitForTurnTerminal(parent, turn.turnId, { afterIndex: cursor });
      const outcome = await waitForScriptOutcome(fixture, parent, cursor);
      expect(outcome).toMatchObject({ status: 'error', code, effectCount: 0 });
      expect(scriptResult((await acknowledgment.received).lastUserText)).toMatchObject({
        requestViewId: outcome.requestViewId, requestOrdinal: outcome.requestOrdinal, status: 'error', error: { code }, effects: [],
      });
      const receiptCursor = client.markEvents();
      acknowledgment.releaseText('Synthetic refusal received.');
      await client.waitForTurnTerminal(parent, undefined, { afterIndex: receiptCursor });
      expect((await client.listChats()).sessions.map(chat => chat.id).sort()).toEqual([parent, shell].sort());
      expect((await client.getMessages(shell)).messages).toEqual(before.messages);
      expect(await readFile(path, 'utf8')).toBe('human');
    }
  });
}, 60_000);
