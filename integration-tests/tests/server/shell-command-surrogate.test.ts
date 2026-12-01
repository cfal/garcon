import { expect, test } from 'bun:test';
import { join } from 'node:path';
import type { AgentRunFailedMessage, ChatActivityUpdatedMessage } from '../../../common/ws-events.js';
import { executionBackend } from '../../support/execution-backend.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const error = 'A non-empty, well-formed Unicode shell command without NUL bytes is required.';

async function assertRefusalTail(
  client: GarconTestClient, failed: AgentRunFailedMessage, afterIndex: number, removed: boolean,
): Promise<void> {
  const { chatId, turnId } = failed;
  const running = await client.waitForProcessing(chatId, true, { afterIndex });
  const start = client.events().lastIndexOf(running);
  await client.waitForProcessing(chatId, false, { afterIndex: start + 1 });
  if (!removed) {
    await client.waitForEvent(
      (event): event is ChatActivityUpdatedMessage =>
        event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === 'error',
      'refused resume error activity', { afterIndex: start + 1 },
    );
    await client.ping();
  }

  const sequence: Array<string | null> = [];
  const last = new Map<string, string | null>();
  for (const event of client.eventsSince(start)) {
    if (!('chatId' in event) || event.chatId !== chatId) continue;
    if (event.type === 'chat-processing-updated' || event.type === 'chat-activity-updated') {
      const value = event.type === 'chat-processing-updated' ? event.phase : event.activityStatus;
      if (last.get(event.type) !== value) sequence.push(value);
      last.set(event.type, value);
    } else if (event.type === 'chat-messages') {
      sequence.push(event.turnId === turnId ? 'failed row' : 'input row');
    } else if (event.type === 'chat-session-deleted' || event.type === 'agent-run-failed'
      || event.type === 'agent-run-finished') {
      sequence.push(event.type);
    }
  }
  expect(sequence).toEqual(removed
    ? ['running', 'working', 'input row', 'failed row', 'chat-session-deleted', null, 'agent-run-failed']
    : ['running', 'working', 'input row', 'failed row', 'error', null, 'agent-run-failed']);
}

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
    const refusedStart = await client.waitForTurnTerminal(rejected);
    expect(refusedStart).toMatchObject({ type: 'agent-run-failed', error });
    if (process.env.GARCON_TEST_TRACE_DIR && refusedStart.type === 'agent-run-failed') {
      await assertRefusalTail(client, refusedStart, 0, true);
    }
    expect((await client.listChats()).sessions.some(chat => chat.id === rejected)).toBe(false);
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);

    const chatId = fixture.newChatId();
    const accepted = await start(chatId, ': > valid-command; # \ufffd');
    expect(await client.waitForTurnTerminal(chatId, accepted.turnId)).toMatchObject({ type: 'agent-run-finished' });
    expect(await Bun.file(join(projectPath, 'valid-command')).exists()).toBe(true);
    await client.waitForProcessing(chatId, false);
    const beforeResume = client.markEvents();
    const resumed = await client.runChat({
      chatId, command, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    const failed = await client.waitForTurnTerminal(chatId, resumed.turnId);
    expect(failed).toMatchObject({ type: 'agent-run-failed', error });
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);
    if (process.env.GARCON_TEST_TRACE_DIR && failed.type === 'agent-run-failed') {
      await assertRefusalTail(client, failed, beforeResume, false);
    }
  }, { executionBackend: backend });
}, 60_000);
