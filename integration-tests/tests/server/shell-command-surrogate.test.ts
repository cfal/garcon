import { expect, test } from 'bun:test';
import { join } from 'node:path';
import type { AgentRunFailedMessage, AgentRunFinishedMessage, ChatActivityUpdatedMessage } from '../../../contract/ws-events.js';
import { executionBackend } from '../../support/execution-backend.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const error = 'A non-empty, well-formed Unicode shell command without NUL bytes is required.';

function distinct<T>(values: T[]): T[] {
  return values.filter((value, index) => index === 0 || value !== values[index - 1]);
}

async function assertRefusalTail(
  client: GarconTestClient, failed: AgentRunFailedMessage | AgentRunFinishedMessage, afterIndex: number, removed: boolean,
): Promise<void> {
  expect(failed).toMatchObject({ type: 'agent-run-failed', error });
  const { chatId, turnId } = failed;
  const running = await client.waitForProcessing(chatId, true, { afterIndex });
  const start = client.events().lastIndexOf(running);
  const idle = await client.waitForProcessing(chatId, false, { afterIndex: start + 1 });
  if (!removed) {
    await client.waitForEvent(
      (event): event is ChatActivityUpdatedMessage =>
        event.type === 'chat-activity-updated' && event.chatId === chatId && event.activityStatus === 'error',
      'refused resume error activity', { afterIndex },
    );
  }
  // The extra start ping is a socket barrier, not a new golden reply.
  await client.ping(removed ? { trace: 'omit' } : {});

  const frames = client.eventsSince(afterIndex).filter(event => 'chatId' in event && event.chatId === chatId);
  const processing = frames.flatMap(event => event.type === 'chat-processing-updated' ? [event.phase] : []);
  const activity = frames.flatMap(event => event.type === 'chat-activity-updated' ? [event.activityStatus] : []);
  const rows = frames.filter(event => event.type === 'chat-messages');
  const deletions = frames.filter(event => event.type === 'chat-session-deleted');
  const terminals = frames.filter(event => event.type === 'agent-run-failed' || event.type === 'agent-run-finished');

  // Resume can still receive equal snapshots of the previous completed turn.
  expect(distinct(removed ? processing : [null, ...processing])).toEqual(removed ? ['running', null] : [null, 'running', null]);
  expect(distinct(removed ? activity : ['complete', ...activity])).toEqual(removed ? ['working'] : ['complete', 'working', 'error']);
  expect(rows.map(row => row.turnId === turnId ? 'failed row' : 'input row')).toEqual(['input row', 'failed row']);
  expect(terminals).toEqual([failed]);
  expect(deletions).toHaveLength(removed ? 1 : 0);
  expect(frames.indexOf(rows[1]!)).toBeLessThan(frames.indexOf(idle));
  expect(frames.indexOf(idle)).toBeLessThan(frames.indexOf(failed));
  if (removed) {
    expect(frames.indexOf(rows[1]!)).toBeLessThan(frames.indexOf(deletions[0]!));
    expect(frames.indexOf(deletions[0]!)).toBeLessThan(frames.indexOf(idle));
  }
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
    await assertRefusalTail(client, refusedStart, 0, true);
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
    await assertRefusalTail(client, failed, beforeResume, false);
    expect(await Bun.file(join(projectPath, 'must-not-execute')).exists()).toBe(false);
  }, { executionBackend: backend });
}, 60_000);
