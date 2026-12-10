import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { executionBackend } from '../../support/execution-backend.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const refusal = {
  status: 400,
  body: { error: 'Request body is not well-formed Unicode.', errorCode: 'VALIDATION_FAILED', retryable: false },
};

async function assertNothingPublished(client: GarconTestClient, chatId: string, afterIndex: number): Promise<void> {
  await client.ping({ trace: 'omit' });
  expect(client.eventsSince(afterIndex).filter(event => 'chatId' in event && event.chatId === chatId)).toEqual([]);
}

test(`Shell refuses unpaired source on start and resume before admission (${backend})`, async () => {
  await withIntegrationFixture('shell-ill-formed-source', async fixture => {
    const { client, executionDirs } = fixture;
    const projectPath = executionDirs.project;
    const start = (chatId: string, command: string) => client.startChat({
      chatId, command, projectPath, agentId: 'shell', model: 'sh',
      permissionMode: 'default', thinkingMode: 'none',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    const command = ': > must-not-execute; # \ud800';
    const rejected = fixture.newChatId();
    const beforeStart = client.markEvents();
    expect(await rejectionOf(start(rejected, command))).toMatchObject(refusal);
    await assertNothingPublished(client, rejected, beforeStart);
    expect((await client.listChats()).sessions.some(chat => chat.id === rejected)).toBe(false);

    const chatId = fixture.newChatId();
    const accepted = await start(chatId, ': > valid-command; # �');
    expect(await client.waitForTurnTerminal(chatId, accepted.turnId)).toMatchObject({ type: 'agent-run-finished' });
    expect(await Bun.file(join(projectPath, 'valid-command')).exists()).toBe(true);
    await client.waitForProcessing(chatId, false);
    const rowsBefore = (await client.getMessages(chatId)).messages.length;
    const beforeResume = client.markEvents();
    expect(await rejectionOf(client.runChat({
      chatId, command, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    }))).toMatchObject(refusal);
    await assertNothingPublished(client, chatId, beforeResume);
    expect((await client.getMessages(chatId)).messages).toHaveLength(rowsBefore);
    expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);
  }, { executionBackend: backend });
}, 60_000);
