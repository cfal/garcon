import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ScheduledPromptDefinitionInput } from '../../../contract/scheduled-prompts.js';
import type { AgentRunFailedMessage, AgentRunFinishedMessage } from '../../../contract/ws-events.js';
import { executionBackend } from '../../support/execution-backend.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const refusal = {
  status: 400,
  body: { error: 'Request body is not well-formed Unicode.', errorCode: 'VALIDATION_FAILED', retryable: false },
};

function refusedSource(file: string): string {
  return `: > ${file}; # ${String.fromCharCode(0xd800)} {{chat_id}}`;
}

function startShell(fixture: IntegrationFixture, command = ':') {
  return fixture.client.startChat({
    chatId: fixture.newChatId(),
    agentId: 'shell', model: 'sh', permissionMode: 'default', thinkingMode: 'none',
    projectPath: fixture.executionDirs.project, origin: 'interactive',
    agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
    clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command,
  });
}

async function startIdleShell(fixture: IntegrationFixture): Promise<string> {
  const started = await startShell(fixture);
  const { client } = fixture;
  expect((await client.waitForTurnTerminal(started.chatId, started.turnId)).type).toBe('agent-run-finished');
  await client.waitForProcessing(started.chatId, false);
  return started.chatId;
}

test.each(['create', 'edit'] as const)('refuses an ill-formed Shell queue %s before it is queued', async (operation) => {
  await withIntegrationFixture(`shell-queue-surrogate-${operation}`, async fixture => {
    const started = await startShell(fixture, 'while [ ! -f release-queue ]; do sleep 0.05; done');
    const { chatId } = started;
    const { client } = fixture;
    const file = `queue-${operation}-must-not-run`;
    let expected: [string, number][] = [];
    if (operation === 'create') {
      expect(await rejectionOf(client.enqueueNew(chatId, refusedSource(file)))).toMatchObject(refusal);
    } else {
      const queued = await client.enqueueNew(chatId, ':');
      expect(await rejectionOf(client.replaceQueued({
        chatId, entryId: queued.entryId, expectedRevision: 1,
        clientRequestId: crypto.randomUUID(), content: refusedSource(file),
      }))).toMatchObject(refusal);
      expected = [[queued.entryId, 1]];
    }
    const queue = (await client.getExecutionControl(chatId)).queue.entries;
    expect(queue.map(entry => [entry.id, entry.revision])).toEqual(expected);
    expect(queue.map(entry => entry.content)).toEqual(expected.map(() => ':'));
    const released = client.markEvents();
    await writeFile(join(fixture.executionDirs.project, 'release-queue'), '');
    expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
    if (operation === 'edit') {
      expect(await client.waitForEvent(
        (event): event is AgentRunFailedMessage | AgentRunFinishedMessage =>
          (event.type === 'agent-run-failed' || event.type === 'agent-run-finished')
          && event.chatId === chatId && event.turnId !== started.turnId,
        'queued entry turn', { afterIndex: released },
      )).toMatchObject({ type: 'agent-run-finished' });
    }
    await client.waitForProcessing(chatId, false);
    expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    expect(await Bun.file(join(fixture.executionDirs.project, file)).exists()).toBe(false);
  }, { executionBackend: backend });
}, 60_000);

test('refuses ill-formed Shell schedules before they are stored', async () => {
  await withIntegrationFixture('shell-schedule-surrogate', async fixture => {
    const chatId = await startIdleShell(fixture);
    const { client } = fixture;
    const schedule = { type: 'once', runAtUtc: '2099-01-01T00:00:00.000Z' } as const;
    const definitions: ScheduledPromptDefinitionInput[] = [
      { schedule, target: { type: 'existing-chat', chatId, busyBehavior: 'queue' }, prompt: refusedSource('existing') },
      { schedule, target: {
        type: 'new-chat', executorId: client.executorId, agentId: 'shell', model: 'sh',
        projectPath: fixture.executionDirs.project, apiProviderId: null, modelEndpointId: null, modelProtocol: null,
        permissionMode: 'default', thinkingMode: 'none',
        agentSettingsById: { shell: { ownerId: 'shell', schemaVersion: 1, values: {} } },
        tags: [], preambleChoice: { mode: 'defaults' },
      }, prompt: refusedSource('new') },
      { schedule, name: `Name ${String.fromCharCode(0xdc00)}`,
        target: { type: 'existing-chat', chatId, busyBehavior: 'queue' }, prompt: ':' },
    ];
    const before = await client.getScheduledPrompts();
    for (const definition of definitions) {
      expect(await rejectionOf(client.createScheduledPrompt({ expectedRevision: before.revision, scheduledPrompt: definition })))
        .toMatchObject(refusal);
    }
    expect(await rejectionOf(client.post('/api/v1/scheduled-prompts/in', {
      chatId, duration: '1h', prompt: refusedSource('in'),
    }))).toMatchObject(refusal);
    const after = await client.getScheduledPrompts();
    expect(after.revision).toBe(before.revision);
    expect(after.prompts).toEqual(before.prompts);
    const stored = await readFile(join(fixture.dirs.workspace, 'scheduled-prompts.json'), 'utf8').catch(() => '');
    expect(stored).not.toContain('\\ud800');
    expect(stored).not.toContain('\\udc00');
  }, { executionBackend: backend });
}, 60_000);
