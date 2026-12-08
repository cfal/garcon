import { expect, test } from 'bun:test';
import type { UpdateChatTitleResponse } from '../../../contract/chat-title-contracts.js';
import type { ChatTitleUpdatedMessage } from '../../../contract/ws-events.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

test('a committed session name is broadcast to connected clients', async () => {
  await withIntegrationFixture('session-name', async fixture => {
    const { client, directAgents, executionDirs } = fixture;
    const chatId = fixture.newChatId();
    const start = await client.startDirectChat({
      chatId, content: 'Synthetic session', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, start.turnId);

    const title = 'Synthetic session name';
    const cursor = client.markEvents();
    expect(await client.put<UpdateChatTitleResponse>('/api/v1/app/session-name', { chatId, title }))
      .toEqual({ success: true, chatId, title, changed: true });
    const event = await client.waitForEvent(
      (message): message is ChatTitleUpdatedMessage =>
        message.type === 'chat-title-updated' && message.chatId === chatId,
      'session name broadcast',
      { afterIndex: cursor, timeoutMs: 3_000 },
    );
    expect(event.title).toBe(title);
  }, { executionBackend: 'in-process' });
});
