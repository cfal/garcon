import { expect, test } from 'bun:test';
import { join } from 'node:path';
import type { ChatActivityUpdatedMessage } from '../../../common/ws-events.js';
import { executionBackend } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const error = 'A non-empty, well-formed Unicode shell command without NUL bytes is required.';

test(`Shell refuses unpaired source on start and resume without executing it (${backend})`, async () => {
  await withIntegrationFixture('shell-ill-formed-source', async fixture => {
    const { client, executionDirs } = fixture;
    const projectPath = executionDirs.project;
    const start = (chatId: string, command: string) => client.startChat({
      chatId, command, projectPath, agentId: 'shell', model: 'sh',
      permissionMode: 'default', thinkingMode: 'none',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    const rejected = fixture.newChatId();
    const command = ': > must-not-execute; # \ud800';
    expect(await rejectionOf(start(rejected, command))).toMatchObject({
      status: 422, body: { error, errorCode: 'INVALID_SETTINGS', retryable: false },
    });
    expect(await client.waitForTurnTerminal(rejected)).toMatchObject({ type: 'agent-run-failed', error });
    expect((await client.listChats()).sessions.some(chat => chat.id === rejected)).toBe(false);
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);

    const chatId = fixture.newChatId();
    const accepted = await start(chatId, ': > valid-command; # \ufffd');
    expect(await client.waitForTurnTerminal(chatId, accepted.turnId)).toMatchObject({ type: 'agent-run-finished' });
    expect(await Bun.file(join(projectPath, 'valid-command')).exists()).toBe(true);
    await client.waitForProcessing(chatId, false);
    const resumed = await client.runChat({
      chatId, command, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    const failed = await client.waitForTurnTerminal(chatId, resumed.turnId);
    expect(failed).toMatchObject({ type: 'agent-run-failed', error });
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);
    if (process.env.GARCON_TEST_TRACE_DIR) {
      // The failure receipt precedes two further processing/activity publications.
      await client.waitForEventCount(
        (event): event is ChatActivityUpdatedMessage =>
          event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === 'error',
        2, 'post-refusal activity publications', { afterIndex: client.events().lastIndexOf(failed) + 1 },
      );
      await client.ping();
    }
  }, { executionBackend: backend });
}, 60_000);
