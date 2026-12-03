import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ScheduledPromptsInvalidatedMessage } from '../../../contract/ws-events.js';
import type { ScheduledPromptDefinitionInput } from '../../../contract/scheduled-prompts.js';
import { executionBackend } from '../../support/execution-backend.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

const backend = executionBackend();
const invalidSource = 'A non-empty, well-formed Unicode shell command without NUL bytes is required.';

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

test.each(['create', 'edit'] as const)('refuses an ill-formed Shell queue %s before execution', async (operation) => {
  await withIntegrationFixture(`shell-queue-surrogate-${operation}`, async fixture => {
    const started = await startShell(fixture, 'while [ ! -f release-queue ]; do sleep 0.05; done');
    const { chatId } = started;
    const { client } = fixture;
    const file = `queue-${operation}-must-not-run`;
    const queued = await client.enqueueNew(chatId, operation === 'create' ? refusedSource(file) : ':');
    expect(queued.control.queue.entries.map(entry => [entry.id, entry.revision])).toEqual([[queued.entryId, 1]]);
    if (operation === 'edit') {
      const edited = await client.replaceQueued({
        chatId, entryId: queued.entryId, expectedRevision: 1,
        clientRequestId: crypto.randomUUID(), content: refusedSource(file),
      });
      expect(edited.control.queue.entries.map(entry => [entry.id, entry.revision])).toEqual([[queued.entryId, 2]]);
    }
    const paused = await client.pauseQueue(chatId);
    const pauseId = paused.control.queue.pause?.id;
    if (!pauseId) throw new Error('Manual queue pause was not installed');
    await writeFile(join(fixture.executionDirs.project, 'release-queue'), '');
    expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
    const afterIndex = client.markEvents();
    await client.resumeQueue(chatId, pauseId);
    expect(await client.waitForTurnTerminal(chatId, undefined, { afterIndex })).toMatchObject({
      type: 'agent-run-failed', error: invalidSource,
    });
    expect(await Bun.file(join(fixture.executionDirs.project, file)).exists()).toBe(false);
    const controlChat = await startIdleShell(fixture);
    const controlCursor = client.markEvents();
    const controlFile = 'queue-genuine-replacement-runs';
    await client.enqueueNew(controlChat, ': > ' + controlFile + '; # \ufffd');
    expect((await client.waitForTurnTerminal(controlChat, undefined, { afterIndex: controlCursor })).type)
      .toBe('agent-run-finished');
    expect(await Bun.file(join(fixture.executionDirs.project, controlFile)).exists()).toBe(true);
  }, { executionBackend: backend });
}, 60_000);

test('refuses persisted ill-formed Shell schedules after controller restart', async () => {
  await withIntegrationFixture('shell-schedule-surrogate', async fixture => {
    const chatId = await startIdleShell(fixture);
    const queuedChatId = await startIdleShell(fixture);
    const now = Date.now();
    const minute = 60_000;
    const nextMinute = Math.floor(now / minute) * minute + minute;
    const runAtUtc = new Date(nextMinute - now >= 15_000 ? nextMinute : nextMinute + minute).toISOString();
    const schedule = { type: 'once', runAtUtc } as const;
    const existingFile = 'existing-schedule-must-not-run';
    const queuedFile = 'queued-schedule-must-not-run';
    const newFile = 'new-schedule-must-not-run';
    const definitions: ScheduledPromptDefinitionInput[] = [
      { schedule, target: { type: 'existing-chat', chatId, busyBehavior: 'queue' }, prompt: refusedSource(existingFile) },
      { schedule, target: { type: 'existing-chat', chatId: queuedChatId, busyBehavior: 'queue' }, prompt: refusedSource(queuedFile) },
      { schedule, target: {
        type: 'new-chat', executorId: fixture.client.executorId, agentId: 'shell', model: 'sh',
        projectPath: fixture.executionDirs.project, apiProviderId: null, modelEndpointId: null, modelProtocol: null,
        permissionMode: 'default', thinkingMode: 'none',
        agentSettingsById: { shell: { ownerId: 'shell', schemaVersion: 1, values: {} } },
        tags: [], preambleChoice: { mode: 'defaults' },
      }, prompt: refusedSource(newFile) },
    ];
    let revision = (await fixture.client.getScheduledPrompts()).revision;
    const ids: string[] = [];
    for (const definition of definitions) {
      const created = await fixture.client.createScheduledPrompt({ expectedRevision: revision, scheduledPrompt: definition });
      expect(created.scheduledPrompt.prompt).toBe(definition.prompt);
      ids.push(created.scheduledPrompt.id);
      revision = created.snapshot.revision;
    }
    const stored = await readFile(join(fixture.dirs.workspace, 'scheduled-prompts.json'), 'utf8');
    const storedDefinition = JSON.parse(stored) as { prompts: { id: string; prompt: string }[] };
    expect(storedDefinition.prompts.map(prompt => [prompt.id, prompt.prompt]))
      .toEqual(ids.map((id, index) => [id, definitions[index]?.prompt]));
    expect(stored).toContain('\\ud800');

    await fixture.restartGarcon();
    const { client } = fixture;
    const afterIndex = client.markEvents();
    const held = await client.runChat({
      chatId: queuedChatId, command: 'while [ ! -f release-schedule ]; do sleep 0.05; done',
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    });
    const timeoutMs = 90_000;
    const [existing, created] = await Promise.all([
      client.waitForTurnTerminal(chatId, undefined, { afterIndex, timeoutMs }),
      client.waitForEvent(
        (event): event is Extract<typeof event, { type: 'agent-run-failed' }> =>
          event.type === 'agent-run-failed' && event.chatId !== chatId && event.chatId !== queuedChatId,
        'scheduled new-chat failure', { afterIndex, timeoutMs },
      ),
      client.waitForEventCount(
        (event): event is ScheduledPromptsInvalidatedMessage =>
          event.type === 'scheduled-prompts-invalidated' && event.reason === 'executed',
        definitions.length,
        'scheduled prompt execution', { afterIndex, timeoutMs },
      ),
    ]);
    const settled = await client.getScheduledPrompts();
    expect(settled.revision).toBe(revision + definitions.length);
    expect(settled.prompts).toEqual([]);
    expect(existing).toMatchObject({ type: 'agent-run-failed', error: invalidSource });
    expect(created).toMatchObject({ type: 'agent-run-failed', error: invalidSource });
    expect((await client.getExecutionControl(queuedChatId)).queue.entries).toHaveLength(1);
    await writeFile(join(fixture.executionDirs.project, 'release-schedule'), '');
    expect((await client.waitForTurnTerminal(queuedChatId, held.turnId, { afterIndex })).type)
      .toBe('agent-run-finished');
    expect(await client.waitForEvent(
      (event): event is Extract<typeof event, { type: 'agent-run-failed' }> =>
        event.type === 'agent-run-failed' && event.chatId === queuedChatId && event.turnId !== held.turnId,
      'scheduled queued-turn failure', { afterIndex },
    ))
      .toMatchObject({ type: 'agent-run-failed', error: invalidSource });
    expect(new Set((await client.listChats()).sessions.map(chat => chat.id))).toEqual(new Set([chatId, queuedChatId]));
    for (const file of [existingFile, queuedFile, newFile]) {
      expect(await Bun.file(join(fixture.executionDirs.project, file)).exists()).toBe(false);
    }
  }, { executionBackend: backend });
}, 120_000);
