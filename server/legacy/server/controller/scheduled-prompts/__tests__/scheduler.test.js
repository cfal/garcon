import { inspectProjectDirectory } from '../../__tests__/project-inspector.ts';
import { afterEach, describe, expect, it, mock, setSystemTime, spyOn } from 'bun:test';
import { promises as fs } from 'fs';
import os from 'os';
import path from 'path';
import { randomUUID } from 'crypto';
import { DomainError } from '../../../common/domain-error.ts';
import { ScheduledPromptRunLog } from '../run-log.ts';
import { bunCronRuntime, cronExpressionForUtcInstant, ScheduledPromptScheduler } from '../scheduler.ts';
import { ScheduledPromptStore } from '../store.ts';
import { parseGarconSchedule, garconScheduleActionContent } from '../../../../../../common/garcon-schedule.ts';
import { AtomicJsonWriteError } from '../../../common/json-file-store.ts';
import { ExecutorReferenceWrites } from '../../executors/reference-writes.js';
import { withPromiseTimeout } from '../../../common/promise-timeout.js';
import { withFailingDirectorySync } from '../../../common/__tests__/atomic-write-failure.ts';

const createdDirs = [];

async function tempDir() {
  const dir = path.join(os.tmpdir(), `garcon-scheduler-${randomUUID()}`);
  await fs.mkdir(dir, { recursive: true });
  createdDirs.push(dir);
  return dir;
}

function recurringPrompt(nextRunAt) {
  return {
    id: 'repeat',
    enabled: true,
    schedule: { type: 'recurring', intervalMinutes: 60, nextRunAt, endAt: null },
    target: { type: 'existing-chat', chatId: '123', busyBehavior: 'queue' },
    prompt: 'Continue the work',
    createdAt: '2029-01-01T00:00:00.000Z',
    updatedAt: '2029-01-01T00:00:00.000Z',
  };
}

function recurringDefinition(firstRunAtUtc, intervalMinutes = 1440) {
  return {
    schedule: {
      type: 'recurring',
      intervalMinutes,
      firstRunAtUtc,
      endAtUtc: null,
    },
    target: { type: 'existing-chat', chatId: '123', busyBehavior: 'queue' },
    prompt: 'Continue the work',
  };
}

function newChatDefinition(firstRunAtUtc, thinkingMode = 'none') {
  return {
    schedule: {
      type: 'recurring',
      intervalMinutes: 1440,
      firstRunAtUtc,
      endAtUtc: null,
    },
    target: {
      type: 'new-chat',
      agentId: 'amp',
      projectPath: process.cwd(),
      model: 'medium',
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      permissionMode: 'default',
      thinkingMode,
      agentSettingsById: {
        amp: { ownerId: 'amp', schemaVersion: 2, values: {} },
      },
      tags: [],
      preambleChoice: { mode: 'defaults' },
    },
    prompt: 'Continue the work',
  };
}

function agentCapabilities(supportedThinkingModes = ['none', 'high']) {
  return {
    executionPolicy: () => 'conversation',
    chatExecutionPolicy: () => 'conversation',
    hasAgent() {
      return true;
    },
    assertExecutorReady() {},
    assertExecutionModeSelectionSupported(agentId, selection) {
      if (
        selection.thinkingMode !== undefined
        && !supportedThinkingModes.includes(selection.thinkingMode)
        && !(selection.thinkingMode === 'none' && supportedThinkingModes.length === 0)
      ) {
        throw new DomainError(
          'VALIDATION_FAILED',
          `Thinking mode ${selection.thinkingMode} is not supported by ${agentId}`,
          422,
        );
      }
    },
  };
}

function preambleCatalog(preambles = []) {
  return { snapshot: () => ({ revision: 1, preambles }) };
}

class FakeCron {
  jobs = [];

  schedule(expression, handler) {
    const job = {
      expression,
      stopped: false,
      stop() {
        this.stopped = true;
      },
      async fire() {
        await handler.call(this);
      },
    };
    this.jobs.push(job);
    return job;
  }
}

async function sameChatScheduler(agents = agentCapabilities()) {
  const dir = await tempDir();
  const store = new ScheduledPromptStore(dir);
  await store.init();
  const cron = new FakeCron();
  const chat = { agentId: 'synthetic-literal', agentOwnershipEpoch: 'synthetic-epoch', model: 'notes' };
  const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
    store, cron, runLog: new ScheduledPromptRunLog(), agents,
    preambles: preambleCatalog(),
    chats: { getChat: (chatId) => chatId === '123' ? chat : null },
    dispatcher: { dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'sent' }) },
  });
  return { store, cron, scheduler, chat, dir };
}

it('pins literal selections through creation, editing, and store restart', async () => {
  const { store, scheduler, chat, dir } = await sameChatScheduler({ ...agentCapabilities(), chatExecutionPolicy: () => 'literal' });
  const expectedSelection = { ...chat };
  const now = new Date('2030-01-01T00:00:00.000Z');
  const created = await scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt: '  Synthetic note\n', expectedSelection }, now);
  expect(created.scheduledPrompt.target.expectedSelection).toEqual(expectedSelection);
  chat.model = 'sh';
  await expect(scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt: 'stale note', expectedSelection }, now))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_SELECTION_CHANGED', status: 409 });
  const edited = await scheduler.update({ id: created.scheduledPrompt.id, expectedRevision: store.revision,
    scheduledPrompt: { ...recurringDefinition('2099-01-01T00:00:00.000Z'), prompt: created.scheduledPrompt.prompt } });
  expect(edited.prompts[0].target.expectedSelection).toEqual(expectedSelection);
  const echoed = await scheduler.update({ id: created.scheduledPrompt.id, expectedRevision: store.revision,
    scheduledPrompt: { ...recurringDefinition('2099-01-01T00:00:00.000Z'),
      target: edited.prompts[0].target, prompt: 'Edited synthetic note' } });
  expect(echoed.prompts[0].target.expectedSelection).toEqual(expectedSelection);
  const reloaded = new ScheduledPromptStore(dir);
  await reloaded.init();
  expect(reloaded.list()[0].target.expectedSelection).toEqual(expectedSelection);
});

it('captures literal selections for Settings and schedule-action creation too', async () => {
  const { scheduler, store, chat } = await sameChatScheduler({ ...agentCapabilities(), chatExecutionPolicy: () => 'literal' });
  const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: recurringDefinition('2099-01-01T00:00:00.000Z') });
  expect(created.prompts[0].target.expectedSelection).toEqual(chat);
  const action = await scheduler.scheduleForChat({ chatId: '123', prompt: 'Synthetic note', busyBehavior: 'skip',
    firstRun: { type: 'after', minutes: 60 }, intervalMinutes: null, endAtUtc: null }, new Date('2030-01-01T00:00:00.000Z'));
  expect(action.scheduledPrompt.target.expectedSelection).toEqual(chat);
  expect(store.list()).toHaveLength(2);
});

it('captures the current literal selection when editing an unguarded schedule', async () => {
  const { scheduler, store, chat } = await sameChatScheduler({
    ...agentCapabilities(),
    chatExecutionPolicy: () => 'literal',
  });
  const runAt = '2099-01-01T00:00:00.000Z';
  const previous = recurringPrompt(runAt);
  await store.create(previous, store.revision);
  chat.model = 'notes-markdown';

  const edited = await scheduler.update({
    id: previous.id,
    expectedRevision: store.revision,
    scheduledPrompt: recurringDefinition(runAt),
  });

  expect(edited.prompts[0].target).toEqual({ ...previous.target, expectedSelection: chat });
  expect(store.list()[0].target).toEqual(edited.prompts[0].target);
});

it('rejects malformed schedule-in expectations without creating a schedule', async () => {
  const { scheduler, store } = await sameChatScheduler();
  for (const expectedSelection of [null, {}, { agentId: 'synthetic-literal', model: 'notes' }]) {
    await expect(scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt: 'Synthetic note', expectedSelection }))
      .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
  }
  expect(store.list()).toEqual([]);
});

it('rejects mismatched captures on general creation and unguarded schedule edits', async () => {
  const { scheduler, store, chat } = await sameChatScheduler();
  const definition = recurringDefinition('2099-01-01T00:00:00.000Z');
  const expectedSelection = { ...chat, model: 'sh' };
  const guarded = { ...definition, target: { ...definition.target, expectedSelection } };
  await expect(scheduler.create({ expectedRevision: 0, scheduledPrompt: guarded }))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_SELECTION_CHANGED', status: 409 });
  expect(store.list()).toEqual([]);
  const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: definition });
  expect(created.prompts[0].target).not.toHaveProperty('expectedSelection');
  await expect(scheduler.update({ expectedRevision: store.revision, id: created.prompts[0].id, scheduledPrompt: guarded }))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_SELECTION_CHANGED', status: 409 });
  expect(store.list()).toEqual(created.prompts);
});

it('retains task names and title templates through create, edit, and clearing', async () => {
  const { store, scheduler } = await sameChatScheduler();
  const definition = newChatDefinition('2030-01-02T09:00:00.000Z');
  definition.name = '  Daily review  ';
  definition.target.chatTitleTemplate = 'Review {{current_date}}';
  const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: definition });
  const prompt = created.prompts[0];
  expect(prompt).toMatchObject({ name: 'Daily review', target: { chatTitleTemplate: 'Review {{current_date}}' } });
  definition.name = 'Edited review';
  const updated = await scheduler.update({ id: prompt.id, expectedRevision: store.revision, scheduledPrompt: definition });
  expect(updated.prompts[0].name).toBe('Edited review');
  expect(updated.prompts[0].target.chatTitleTemplate).toBe('Review {{current_date}}');
  const cleared = newChatDefinition('2030-01-02T09:00:00.000Z');
  await scheduler.update({ id: prompt.id, expectedRevision: store.revision, scheduledPrompt: cleared });
  expect(store.list()[0]).not.toHaveProperty('name');
  expect(store.list()[0].target).not.toHaveProperty('chatTitleTemplate');
});

it('preserves literal schedules from both user and agent admission', async () => {
  const { scheduler } = await sameChatScheduler({ ...agentCapabilities(), chatExecutionPolicy: () => 'literal' });
  const now = new Date('2030-01-01T00:00:00.000Z');
  const source = '/markdown printf "{{chat_id}}"  \n';
  const created = await scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt: source }, now);
  expect(created.scheduledPrompt).toMatchObject({ prompt: source });
  await expect(scheduler.scheduleForChat({
    chatId: '123', prompt: 'Conversational action', busyBehavior: 'queue', firstRun: { type: 'after', minutes: 60 },
    intervalMinutes: null, endAtUtc: null,
  }, now)).resolves.toBeDefined();
});

it('creates and edits existing-chat schedules without a cold executor inventory', async () => {
  const policy = mock(() => { throw new DomainError('EXECUTOR_UNAVAILABLE', 'Offline', 503); });
  const { scheduler, store, chat } = await sameChatScheduler({ ...agentCapabilities(), hasAgent: () => false, chatExecutionPolicy: policy });
  const source = '  /usr/bin/printf "{{chat_id}}"  \n';
  const definition = { ...recurringDefinition('2099-01-01T00:00:00.000Z'), prompt: source };
  const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: definition });
  expect(created.prompts[0].prompt).toBe(source);
  expect(created.prompts[0].target.expectedSelection).toEqual(chat);
  const edited = await scheduler.update({ expectedRevision: created.revision, id: created.prompts[0].id,
    scheduledPrompt: { ...definition, prompt: `${source}\n` } });
  expect(edited.prompts[0].prompt).toBe(`${source}\n`);
  expect(store.list()[0].prompt).toBe(`${source}\n`);
  expect(store.list()[0].target.expectedSelection).toEqual(chat);
  expect(policy).not.toHaveBeenCalled();
  await expect(scheduler.create({ expectedRevision: edited.revision,
    scheduledPrompt: { ...definition, prompt: 'x'.repeat(32_001) } }))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
});

it('checks expanded schedule limits for every execution policy', async () => {
  const now = new Date('2030-01-01T00:00:00.000Z');
  const prompt = `${'x'.repeat(32_000 - '{{chat_id}}'.length)}{{chat_id}}`;
  const conversational = await sameChatScheduler();
  await expect(conversational.scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt }, now))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
  const literal = await sameChatScheduler({ ...agentCapabilities(), chatExecutionPolicy: () => 'literal' });
  await expect(literal.scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt }, now))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
});

it('checks conversation expansion after trimming but preserves literal source for validation', async () => {
  const now = new Date('2030-01-01T00:00:00.000Z');
  const prompt = ' '.repeat(100) + 'x'.repeat(32_000 - 100 - '{{chat_id}} '.length) + '{{chat_id}} ';
  expect(prompt).toHaveLength(32_000);
  const conversation = await sameChatScheduler();
  expect((await conversation.scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt }, now)).scheduledPrompt.prompt)
    .toBe(prompt.trim());
  const literal = await sameChatScheduler({ ...agentCapabilities(), chatExecutionPolicy: () => 'literal' });
  await expect(literal.scheduler.scheduleIn({ chatId: '123', duration: '1h', prompt }, now))
    .rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
});

it('does not dispatch a registered occurrence after an uncertain schedule mutation', async () => {
  const dir = await tempDir();
  const store = new ScheduledPromptStore(dir);
  await store.init();
  const scheduledFor = '2030-01-01T09:00:00.000Z';
  const prompt = recurringPrompt(scheduledFor);
  await store.create(prompt, 0);
  const cron = new FakeCron();
  const dispatch = mock(async () => ({ message: 'Synthetic dispatch' }));
  const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory, store, cron, runLog: new ScheduledPromptRunLog(),
    agents: agentCapabilities(), preambles: preambleCatalog(),
    chats: { getChat: () => ({}) }, dispatcher: { dispatch },
  });
  await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));
  const occurrence = cron.jobs.find(job => job.expression !== '@hourly');
  try {
    await expect(withFailingDirectorySync(dir, () => store.remove(prompt.id, store.revision)))
      .rejects.toMatchObject({ renamed: true });
    const now = spyOn(Date, 'now').mockReturnValue(Date.parse(scheduledFor));
    try { await occurrence.fire(); }
    finally { now.mockRestore(); }
    expect(dispatch).not.toHaveBeenCalled();
    expect(JSON.parse(await fs.readFile(path.join(dir, 'scheduled-prompts.json'), 'utf8')).prompts).toEqual([]);
  } finally { scheduler.stop(); }
});

function commandScheduleRequest(content) {
  const command = parseGarconSchedule(content);
  if (!command) throw new Error('Invalid test command');
  return {
    chatId: '123', firstRun: command.firstRun, intervalMinutes: command.intervalMinutes,
    endAtUtc: command.endAtUtc, busyBehavior: command.busyBehavior,
    prompt: garconScheduleActionContent(command.body),
  };
}

describe('scheduled prompt scheduler', () => {
  afterEach(async () => {
    for (const dir of createdDirs.splice(0)) {
      await fs.rm(dir, { recursive: true, force: true });
    }
  });

  it('builds exact UTC minute expressions', () => {
    expect(cronExpressionForUtcInstant('2030-07-04T13:25:00.000Z')).toBe('25 13 4 7 *');
  });

  it.each(['create', 'update'])('keeps Local occurrences claimable while %s awaits a remote project', async (method) => {
    const due = Date.parse('2030-01-01T09:00:00.000Z');
    setSystemTime(new Date(due - 30_000));
    const store = new ScheduledPromptStore(await tempDir());
    await store.init();
    await store.create({ ...recurringPrompt(new Date(due).toISOString()), id: 'due-local',
      schedule: { type: 'once', nextRunAt: new Date(due).toISOString() } }, 0);
    await store.create({ ...recurringPrompt('2030-01-02T09:00:00.000Z'), id: 'editable' }, store.revision);
    const cron = new FakeCron();
    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const dispatched = [];
    const scheduler = new ScheduledPromptScheduler({
      store, cron, runLog: new ScheduledPromptRunLog(), agents: agentCapabilities(),
      preambles: preambleCatalog(), chats: { getChat: () => ({}) },
      dispatcher: { dispatch: async (prompt) => { dispatched.push(prompt.id); return { outcome: 'sent', chatId: '123', message: 'sent' }; } },
      inspectProject: async (projectPath) => {
        entered.resolve();
        await release.promise;
        return { kind: 'available', effectiveProjectKey: projectPath };
      },
    });
    let saving;
    let refreshing;
    let firing;
    try {
      await scheduler.start(new Date(due - 30_000));
      const occurrence = cron.jobs.find((job) => job.expression === cronExpressionForUtcInstant(new Date(due).toISOString()));
      const definition = newChatDefinition('2030-01-02T12:00:00.000Z');
      definition.target.executorId = '22222222-2222-4222-8222-222222222222';
      saving = scheduler[method]({ id: 'editable', expectedRevision: store.revision, scheduledPrompt: definition })
        .catch((error) => error);
      await entered.promise;
      refreshing = scheduler.snapshotAfterReconciliation();
      setSystemTime(new Date(due + 5_000));
      firing = occurrence.fire();
      await withPromiseTimeout(firing, 1000, 'Local scheduled occurrence');
      expect(dispatched).toEqual(['due-local']);
      setSystemTime(new Date(due + 65_000));
      release.resolve();
      expect(await saving).toMatchObject({ code: 'SCHEDULED_PROMPT_REVISION_CONFLICT' });
      expect(store.get('editable').target.type).toBe('existing-chat');
    } finally {
      release.resolve();
      await Promise.allSettled([saving, refreshing, firing]);
      scheduler.stop();
      setSystemTime();
    }
  });

  it('evaluates UTC cron expressions in UTC', () => {
    const originalCron = Bun.cron;
    const cron = mock(() => ({ stop() {} }));
    Bun.cron = cron;
    try {
      const handler = () => {};
      bunCronRuntime.schedule('25 13 4 7 *', handler);

      expect(cron).toHaveBeenCalledWith('25 13 4 7 *', handler, { tz: 'UTC' });
    } finally {
      Bun.cron = originalCron;
    }
  });

  for (const method of ['create', 'update']) {
    it.each(['time', 'agent'])(`rechecks %s after ${method} finishes project inspection`, async (changed) => {
      const due = Date.parse('2030-01-01T09:00:00.000Z');
      setSystemTime(new Date(due - 30_000));
      const store = new ScheduledPromptStore(await tempDir());
      await store.init();
      await store.create({ ...recurringPrompt('2030-01-02T09:00:00.000Z'), id: 'editable' }, 0);
      const entered = Promise.withResolvers();
      const release = Promise.withResolvers();
      let available = true;
      const scheduler = new ScheduledPromptScheduler({
        store, cron: new FakeCron(), runLog: new ScheduledPromptRunLog(),
        agents: { ...agentCapabilities(), hasAgent: () => available },
        preambles: preambleCatalog(), chats: { getChat: () => ({}) },
        dispatcher: { dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'sent' }) },
        inspectProject: async (projectPath) => {
          entered.resolve();
          await release.promise;
          return { kind: 'available', effectiveProjectKey: projectPath };
        },
      });
      const before = store.list();
      const saving = scheduler[method]({ id: 'editable', expectedRevision: store.revision,
        scheduledPrompt: newChatDefinition(new Date(due).toISOString()) }).catch((error) => error);
      try {
        await entered.promise;
        if (changed === 'time') setSystemTime(new Date(due + 5_000));
        else available = false;
        release.resolve();
        expect(await saving).toMatchObject({
          code: changed === 'time' ? 'SCHEDULED_PROMPT_VALIDATION_FAILED' : 'UNSUPPORTED_AGENT',
        });
        expect(store.list()).toEqual(before);
      } finally {
        release.resolve();
        await saving;
        scheduler.stop();
        setSystemTime();
      }
    });
  }

  it('reports an unready target executor before agent inventory and project inspection', async () => {
    const store = new ScheduledPromptStore(await tempDir());
    await store.init();
    const hasAgent = mock(() => false);
    const inspectProject = mock(async (projectPath) => ({ kind: 'available', effectiveProjectKey: projectPath }));
    const scheduler = new ScheduledPromptScheduler({
      store, cron: new FakeCron(), runLog: new ScheduledPromptRunLog(),
      agents: {
        ...agentCapabilities(),
        hasAgent,
        assertExecutorReady() {
          throw new DomainError('EXECUTOR_UNAVAILABLE', 'Executor is unavailable', 503, true);
        },
      },
      preambles: preambleCatalog(), chats: { getChat: () => ({}) },
      dispatcher: { dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'sent' }) },
      inspectProject,
    });
    const definition = newChatDefinition('2030-01-02T09:00:00.000Z');
    definition.target.executorId = '22222222-2222-4222-8222-222222222222';
    try {
      await expect(scheduler.create({ expectedRevision: store.revision, scheduledPrompt: definition }))
        .rejects.toMatchObject({ code: 'EXECUTOR_UNAVAILABLE', status: 503 });
      expect(hasAgent).not.toHaveBeenCalled();
      expect(inspectProject).not.toHaveBeenCalled();
      expect(store.list()).toEqual([]);
    } finally {
      scheduler.stop();
    }
  });

  it.each([1, 5, 60, 90])('claims and registers the next %i-minute occurrence before dispatch', async (intervalMinutes) => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const scheduledFor = '2030-01-01T09:00:00.000Z';
    const prompt = recurringPrompt(scheduledFor);
    prompt.schedule.intervalMinutes = intervalMinutes;
    await store.create(prompt, 0);
    const nextRunAt = new Date(Date.parse(scheduledFor) + intervalMinutes * 60_000).toISOString();
    const cron = new FakeCron();
    const observations = [];
    const runLog = new ScheduledPromptRunLog();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog,
      dispatcher: {
        async dispatch(prompt) {
          observations.push({ prompt, persisted: store.get(prompt.id) });
          expect(cron.jobs.some((job) => !job.stopped && job.expression === cronExpressionForUtcInstant(nextRunAt))).toBe(true);
          return { outcome: 'sent', chatId: '123', message: 'Prompt sent to chat 123.' };
        },
      },
      chats: {
        getChat() {
          return {};
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));
    const occurrence = cron.jobs.find((job) => job.expression !== '@hourly');
    const originalNow = Date.now;
    Date.now = () => Date.parse(scheduledFor);
    try {
      await occurrence.fire();
    } finally {
      Date.now = originalNow;
      scheduler.stop();
    }

    expect(observations).toHaveLength(1);
    expect(observations[0].persisted.schedule.nextRunAt).toBe(nextRunAt);
    expect(occurrence.stopped).toBe(true);
    expect(runLog.list().at(-1)).toEqual({
      at: expect.any(String),
      scheduledPromptId: prompt.id,
      promptLabel: 'Continue the work',
      outcome: 'sent',
      chatId: '123',
      message: 'Prompt sent to chat 123.',
    });
  });

  it('attributes missed and failed occurrences to their prompt in the run log', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const missedPrompt = recurringPrompt('2030-01-01T06:15:00.000Z');
    const failingPrompt = { ...recurringPrompt('2030-01-01T09:00:00.000Z'), id: 'failing-prompt' };
    await store.create(missedPrompt, 0);
    await store.create(failingPrompt, store.revision);
    const cron = new FakeCron();
    const runLog = new ScheduledPromptRunLog();
    const scheduler = new ScheduledPromptScheduler({
      inspectProject: inspectProjectDirectory,
      store,
      runLog,
      dispatcher: {
        async dispatch() {
          throw new Error('Chat is unavailable');
        },
      },
      chats: { getChat: () => ({}) },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2030-01-01T08:30:00.000Z'));
    const occurrence = cron.jobs.find(
      (job) => !job.stopped && job.expression === cronExpressionForUtcInstant('2030-01-01T09:00:00.000Z'),
    );
    const originalNow = Date.now;
    Date.now = () => Date.parse('2030-01-01T09:00:00.000Z');
    try {
      await occurrence.fire();
    } finally {
      Date.now = originalNow;
      scheduler.stop();
    }

    expect(runLog.list()).toEqual([
      {
        at: '2030-01-01T08:30:00.000Z',
        scheduledPromptId: missedPrompt.id,
        promptLabel: 'Continue the work',
        outcome: 'missed',
        chatId: null,
        message: 'Skipped 3 missed occurrences; next run is 2030-01-01T09:15:00.000Z.',
      },
      {
        at: expect.any(String),
        scheduledPromptId: 'failing-prompt',
        promptLabel: 'Continue the work',
        outcome: 'failed',
        chatId: null,
        message: 'Prompt failed: Chat is unavailable.',
      },
    ]);
  });

  it('names one-off runs after prompts that claiming and reconciliation removed', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const oneOff = (id, nextRunAt, prompt) => ({
      ...recurringPrompt(nextRunAt), id, schedule: { type: 'once', nextRunAt }, prompt,
    });
    await store.create(oneOff('missed-once', '2030-01-01T06:00:00.000Z', 'Rotate the keys'), 0);
    await store.create(
      oneOff('run-once', '2030-01-01T09:00:00.000Z', 'Ship the release\nThen announce it'),
      store.revision,
    );
    const cron = new FakeCron();
    const runLog = new ScheduledPromptRunLog();
    const scheduler = new ScheduledPromptScheduler({
      inspectProject: inspectProjectDirectory,
      store,
      runLog,
      dispatcher: {
        async dispatch() {
          // The claimed one-off is already gone from the store when its result is logged.
          expect(store.get('run-once')).toBeNull();
          return { outcome: 'sent', chatId: '123', message: 'Prompt sent to chat 123.' };
        },
      },
      chats: { getChat: () => ({}) },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2030-01-01T08:30:00.000Z'));
    const occurrence = cron.jobs.find((job) => !job.stopped && job.expression !== '@hourly');
    const originalNow = Date.now;
    Date.now = () => Date.parse('2030-01-01T09:00:00.000Z');
    try {
      await occurrence.fire();
    } finally {
      Date.now = originalNow;
      scheduler.stop();
    }

    expect(store.list()).toEqual([]);
    expect(runLog.list()).toMatchObject([
      { scheduledPromptId: 'missed-once', promptLabel: 'Rotate the keys', outcome: 'missed' },
      { scheduledPromptId: 'run-once', promptLabel: 'Ship the release', outcome: 'sent' },
    ]);
  });

  it('keeps the label a run was recorded with after its prompt is edited and removed', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const scheduledFor = '2030-01-01T09:00:00.000Z';
    const prompt = recurringPrompt(scheduledFor);
    await store.create(prompt, 0);
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
      inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'Prompt sent to chat 123.' }),
      },
      chats: { getChat: () => ({}) },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));
    const originalNow = Date.now;
    Date.now = () => Date.parse(scheduledFor);
    try {
      await cron.jobs.find((job) => !job.stopped && job.expression !== '@hourly').fire();
    } finally {
      Date.now = originalNow;
    }

    try {
      const edited = await scheduler.update({
        id: prompt.id,
        expectedRevision: store.revision,
        scheduledPrompt: { ...recurringDefinition('2030-01-01T10:00:00.000Z', 60), prompt: 'Renamed work' },
      });
      expect(edited.prompts[0].prompt).toBe('Renamed work');
      expect(edited.runLog).toMatchObject([
        { scheduledPromptId: prompt.id, promptLabel: 'Continue the work', outcome: 'sent' },
      ]);

      const removed = await scheduler.remove({ id: prompt.id, expectedRevision: store.revision });
      expect(removed.prompts).toEqual([]);
      expect(removed.runLog).toMatchObject([
        { scheduledPromptId: prompt.id, promptLabel: 'Continue the work', outcome: 'sent' },
      ]);
    } finally {
      scheduler.stop();
    }
  });

  it('persists an hourly recurring definition and registers its first run', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat() {
          return {};
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));

    const { snapshot, scheduledPrompt } = await scheduler.create({
      expectedRevision: 0,
      scheduledPrompt: recurringDefinition('2030-01-01T09:15:00.000Z', 360),
    });

    expect(scheduledPrompt).toEqual(snapshot.prompts[0]);
    expect(snapshot.prompts[0]?.schedule).toMatchObject({
      type: 'recurring',
      intervalMinutes: 360,
      nextRunAt: '2030-01-01T09:15:00.000Z',
    });
    expect(cron.jobs.some((job) => job.expression === '15 9 1 1 *')).toBe(true);
    scheduler.stop();
  });

  it('creates a server-timed one-off prompt for the current chat with skip behavior', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat(chatId) {
          return chatId === '123' ? {} : null;
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    const invalidations = [];
    scheduler.onInvalidated((reason) => invalidations.push(reason));

    const result = await scheduler.scheduleIn(
      { chatId: ' 123 ', duration: '1m', prompt: '  Check the build  ' },
      new Date('2029-07-10T12:00:45.000Z'),
    );

    expect(result.scheduledPrompt).toMatchObject({
      schedule: { type: 'once', nextRunAt: '2029-07-10T12:02:00.000Z' },
      target: { type: 'existing-chat', chatId: '123', busyBehavior: 'skip' },
      prompt: 'Check the build',
      createdAt: '2029-07-10T12:00:45.000Z',
    });
    expect(result.snapshot.revision).toBe(1);
    expect(result.scheduledPrompt.target).not.toHaveProperty('expectedSelection');
    expect(result.snapshot.prompts).toEqual([result.scheduledPrompt]);
    expect(cron.jobs).toHaveLength(1);
    expect(cron.jobs[0].expression).toBe('2 12 10 7 *');
    expect(invalidations).toEqual(['created']);
    scheduler.stop();
  });

  it('rejects invalid schedule-in duration, prompt, and chat inputs with typed errors', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat(chatId) {
          return chatId === '123' ? {} : null;
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron: new FakeCron(),
    });
    const now = new Date('2029-07-10T12:00:45.000Z');
    const request = {
      chatId: '123',
      duration: '1m',
      prompt: 'Check the build',
    };

    await expect(scheduler.scheduleIn({ ...request, duration: '2m10s' }, now)).rejects.toMatchObject({
      code: 'SCHEDULE_IN_SUB_MINUTE_UNSUPPORTED',
      status: 400,
    });
    await expect(scheduler.scheduleIn({ ...request, duration: '365d1m' }, now)).rejects.toMatchObject({
      code: 'SCHEDULE_IN_DURATION_TOO_LONG',
      status: 400,
    });
    await expect(scheduler.scheduleIn({ ...request, prompt: '/compact' }, now)).rejects.toMatchObject({
      code: 'SCHEDULED_PROMPT_VALIDATION_FAILED',
      status: 400,
    });
    await expect(scheduler.scheduleIn({ ...request, chatId: 'missing' }, now)).rejects.toMatchObject({
      code: 'SESSION_NOT_FOUND',
      status: 404,
    });
    await expect(scheduler.scheduleIn({ ...request, duration: 3 }, now)).rejects.toMatchObject({
      code: 'SCHEDULE_IN_DURATION_REQUIRED',
      status: 400,
    });

    expect(store.list()).toEqual([]);
  });

  it.each(['1m', '5m', '90m', '366d', '3650d'])('accepts parser-to-scheduler every=%s at one acceptance clock', async (every) => {
    const { store, scheduler, cron } = await sameChatScheduler();
    const request = commandScheduleRequest(`<garcon-schedule every="${every}" />`);
    const now = new Date('2030-01-01T12:00:20.000Z');
    const result = await scheduler.scheduleForChat(request, now);
    const nextRunAt = new Date(Math.ceil((now.getTime() + request.intervalMinutes * 60_000) / 60_000) * 60_000).toISOString();
    expect(result.scheduledPrompt).toMatchObject({
      target: { type: 'existing-chat', chatId: '123', busyBehavior: 'queue' },
      prompt: '<garcon-schedule-action />',
      schedule: { type: 'recurring', intervalMinutes: request.intervalMinutes, nextRunAt, endAt: null },
      createdAt: now.toISOString(),
    });
    expect(cron.jobs[0].expression).toBe(cronExpressionForUtcInstant(nextRunAt));
    expect(result.scheduledPrompt.target).not.toHaveProperty('expectedSelection');
    expect(store.list()).toEqual([result.scheduledPrompt]);
    scheduler.stop();
  });

  it('validates the same-chat runtime boundary independently of the command parser', async () => {
    const { store, scheduler } = await sameChatScheduler();
    const request = commandScheduleRequest('<garcon-schedule every="5m" />');
    const now = new Date('2030-01-01T12:00:20.000Z');
    for (const invalid of [
      { firstRun: null }, { firstRun: { type: 'other' } },
      { firstRun: { type: 'after', minutes: 366 * 1440 } },
      { firstRun: { type: 'after', minutes: 1.5 } },
      { firstRun: { type: 'after', minutes: 0 } },
      { intervalMinutes: null }, { intervalMinutes: 0 }, { intervalMinutes: 1.5 },
      { intervalMinutes: 3650 * 1440 + 1 }, { intervalMinutes: undefined },
      { busyBehavior: 'steer' }, { endAtUtc: 'invalid' },
      { firstRun: { type: 'at', atUtc: '2030-01-01T12:00:00.000Z' } },
      { firstRun: { type: 'at', atUtc: '2030-01-01T12:01:01.000Z' } },
      { firstRun: { type: 'after', minutes: 1 }, intervalMinutes: null, endAtUtc: '2030-01-02T12:00:00.000Z' },
    ]) await expect(scheduler.scheduleForChat({ ...request, ...invalid }, now)).rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_VALIDATION_FAILED' });
    expect(store.list()).toEqual([]);
    scheduler.stop();
  });

  it('serializes same-chat creation with HTTP creation without external revisions or retry', async () => {
    const { store, scheduler } = await sameChatScheduler();
    const now = new Date('2030-01-01T12:00:20.000Z');
    const request = commandScheduleRequest('<garcon-schedule in="1m" busy="skip">Check.</garcon-schedule>');
    const [http, result] = await Promise.all([
      scheduler.create({ expectedRevision: 0, scheduledPrompt: recurringDefinition('2030-01-02T12:00:00.000Z', 5) }),
      scheduler.scheduleForChat(request, now),
    ]);
    expect(http.snapshot.revision).toBe(1);
    expect(result.snapshot.revision).toBe(2);
    expect(new Set(store.list().map((prompt) => prompt.id)).size).toBe(2);
    expect(result.scheduledPrompt).toMatchObject({
      schedule: { type: 'once', nextRunAt: '2030-01-01T12:02:00.000Z' },
      target: { type: 'existing-chat', chatId: '123', busyBehavior: 'skip' },
    });
    scheduler.stop();
  });

  it('reports uncertain creation with its schedule ID after a renamed write or failed rollback', async () => {
    const { store, scheduler, cron } = await sameChatScheduler();
    const request = commandScheduleRequest('<garcon-schedule in="1m" />');
    const now = new Date('2030-01-01T12:00:00.000Z');
    const create = spyOn(store, 'create').mockRejectedValue(new AtomicJsonWriteError('sync failed', true));
    try {
      await expect(scheduler.scheduleForChat(request, now)).rejects.toMatchObject({
        message: 'Scheduled prompt creation outcome is unknown', scheduleId: expect.any(String),
      });
    } finally { create.mockRestore(); }
    const register = spyOn(cron, 'schedule').mockImplementation(() => { throw new Error('register failed'); });
    const remove = spyOn(store, 'remove').mockRejectedValue(new Error('rollback failed'));
    try {
      await expect(scheduler.scheduleForChat(request, now)).rejects.toMatchObject({
        message: 'Scheduled prompt creation outcome is unknown', scheduleId: expect.any(String),
      });
      expect(store.list()).toHaveLength(1);
    } finally { register.mockRestore(); remove.mockRestore(); scheduler.stop(); }
  });

  it.each(['EXECUTOR_NOT_FOUND', 'EXECUTOR_IN_USE'])('restores a retained previous executor after registration failure (%s)', async (code) => {
    let writable = true;
    const references = new ExecutorReferenceWrites(() => {
      if (!writable) throw new DomainError(code, 'Synthetic unavailable executor', code === 'EXECUTOR_NOT_FOUND' ? 404 : 409);
    });
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir, references.retain);
    await store.init();
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
      store, cron, runLog: new ScheduledPromptRunLog(), agents: agentCapabilities(),
      preambles: preambleCatalog(), chats: { getChat: () => null },
      dispatcher: { dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'sent' }) },
      inspectProject: async (projectPath) => ({ kind: 'available', effectiveProjectKey: projectPath }),
      retainExecutorReferences: references.retain,
    });
    const executorId = '22222222-2222-4222-8222-222222222222';
    const definition = newChatDefinition('2099-01-01T00:00:00.000Z');
    definition.target.executorId = executorId;
    const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: definition });
    const id = store.list()[0].id;
    writable = false;
    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const restore = store.restore.bind(store);
    const rollback = spyOn(store, 'restore').mockImplementation(async (previous) => {
      entered.resolve();
      await release.promise;
      return restore(previous);
    });
    const register = spyOn(cron, 'schedule').mockImplementationOnce(() => { throw new Error('Synthetic registration failure'); });
    try {
      const updating = scheduler.update({ id, expectedRevision: created.revision,
        scheduledPrompt: { ...definition, target: { ...definition.target, executorId: undefined } },
      }).catch((error) => error);
      await entered.promise;
      expect(store.get(id).target.executorId).toBeUndefined();
      expect(() => references.assertNoWrites(executorId)).toThrow('A reference to this executor is being saved');
      release.resolve();
      expect(await updating).toMatchObject({ message: 'Synthetic registration failure' });
      expect(store.get(id).target.executorId).toBe(executorId);
      const reopened = new ScheduledPromptStore(dir, references.retain);
      await reopened.init();
      expect(reopened.get(id).target.executorId).toBe(executorId);
      references.assertNoWrites(executorId);
    } finally {
      release.resolve();
      rollback.mockRestore();
      register.mockRestore();
      scheduler.stop();
    }
  });

  it('rejects unsupported new-chat effort before create or update persistence', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const scheduler = new ScheduledPromptScheduler({
      inspectProject: async (projectPath) => ({ kind: 'available', effectiveProjectKey: projectPath }),
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat() {
          return null;
        },
      },
      agents: agentCapabilities([]),
      preambles: preambleCatalog(),
      cron: new FakeCron(),
    });

    await expect(scheduler.create({
      expectedRevision: 0,
      scheduledPrompt: newChatDefinition('2030-01-01T09:00:00.000Z', 'high'),
    })).rejects.toMatchObject({ code: 'VALIDATION_FAILED', status: 422 });
    expect(store.revision).toBe(0);
    expect(store.list()).toEqual([]);

    const { snapshot: created } = await scheduler.create({
      expectedRevision: 0,
      scheduledPrompt: newChatDefinition('2030-01-01T09:00:00.000Z'),
    });
    const scheduledPrompt = created.prompts[0];
    await expect(scheduler.update({
      id: scheduledPrompt.id,
      expectedRevision: created.revision,
      scheduledPrompt: newChatDefinition('2030-01-02T09:00:00.000Z', 'high'),
    })).rejects.toMatchObject({ code: 'VALIDATION_FAILED', status: 422 });

    expect(store.revision).toBe(created.revision);
    expect(store.get(scheduledPrompt.id)?.target).toMatchObject({ thinkingMode: 'none' });
    scheduler.stop();
  });

  it.each(['conversation', 'literal'])('validates preamble composition only when it will be applied: %s', async (policy) => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    const ids = [
      '00000000-0000-4000-8000-000000000001',
      '00000000-0000-4000-8000-000000000002',
    ];
    const definition = newChatDefinition('2030-01-01T09:00:00.000Z');
    definition.target.preambleChoice = { mode: 'explicit', orderedPreambleIds: ids };
    const scheduler = new ScheduledPromptScheduler({
      inspectProject: async (projectPath) => ({ kind: 'available', effectiveProjectKey: projectPath }),
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: { dispatch: async () => ({ outcome: 'sent', chatId: '123', message: 'sent' }) },
      chats: { getChat: () => null },
      agents: { ...agentCapabilities(), executionPolicy: () => policy },
      preambles: preambleCatalog(ids.map((id, index) => ({
        id,
        enabled: true,
        title: `Preamble ${index + 1}`,
        content: 'x'.repeat(32_000),
        scope: { type: 'global' },
        agentIds: [],
        tagFilter: { mode: 'any', tags: [] },
        createdAt: '2029-01-01T00:00:00.000Z',
        updatedAt: '2029-01-01T00:00:00.000Z',
      }))),
      cron: new FakeCron(),
    });

    if (policy === 'literal') {
      await scheduler.create({ expectedRevision: 0, scheduledPrompt: definition });
      expect(store.list()).toHaveLength(1);
    } else {
      await expect(scheduler.create({ expectedRevision: 0, scheduledPrompt: definition }))
        .rejects.toMatchObject({ code: 'PREAMBLE_SELECTION_COMPOSITION_INVALID', status: 422 });
      expect(store.list()).toEqual([]);
    }
  });

  it('keeps the current cron handle active when an edit conflicts', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    await store.create(recurringPrompt('2030-01-01T09:00:00.000Z'), 0);
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat() {
          return {};
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));
    const current = cron.jobs.find((job) => job.expression !== '@hourly');

    await expect(
      scheduler.update({
        id: 'repeat',
        expectedRevision: 0,
        scheduledPrompt: recurringDefinition('2030-01-02T09:00:00.000Z'),
      }),
    ).rejects.toMatchObject({ code: 'SCHEDULED_PROMPT_REVISION_CONFLICT' });

    expect(current.stopped).toBe(false);
    scheduler.stop();
  });

  it('does not let a stale callback evict its replacement handle', async () => {
    const dir = await tempDir();
    const store = new ScheduledPromptStore(dir);
    await store.init();
    await store.create(recurringPrompt('2030-01-01T09:00:00.000Z'), 0);
    const cron = new FakeCron();
    const scheduler = new ScheduledPromptScheduler({
    inspectProject: inspectProjectDirectory,
      store,
      runLog: new ScheduledPromptRunLog(),
      dispatcher: {
        async dispatch() {
          return { outcome: 'sent', chatId: '123', message: 'sent' };
        },
      },
      chats: {
        getChat() {
          return {};
        },
      },
      agents: agentCapabilities(),
      preambles: preambleCatalog(),
      cron,
    });
    await scheduler.start(new Date('2029-12-31T00:00:00.000Z'));
    const stale = cron.jobs.find((job) => job.expression !== '@hourly');
    await scheduler.update({
      id: 'repeat',
      expectedRevision: 1,
      scheduledPrompt: recurringDefinition('2030-01-02T09:00:00.000Z'),
    });
    const replacement = cron.jobs.find((job) => job.expression === '0 9 2 1 *');

    await stale.fire();
    scheduler.stop();

    expect(replacement.stopped).toBe(true);
  });
});


describe('scheduled prompt enablement', () => {
  afterEach(() => setSystemTime());

  it('defaults on, persists pauses across restart, and fences stale cron callbacks', async () => {
    setSystemTime(new Date('2030-01-01T00:00:00.000Z'));
    const { store, cron, scheduler } = await sameChatScheduler();
    const { snapshot: created } = await scheduler.create({ expectedRevision: 0, scheduledPrompt: recurringDefinition('2030-01-01T01:00:00.000Z', 60) });
    const prompt = created.prompts[0];
    expect(prompt.enabled).toBe(true);
    const oldJob = cron.jobs[0];
    const paused = await scheduler.setEnabled({ expectedRevision: created.revision, id: prompt.id, enabled: false });
    expect(paused.prompts[0].enabled).toBe(false);
    expect(oldJob.stopped).toBe(true);
    setSystemTime(new Date('2030-01-01T01:00:00.000Z'));
    await oldJob.fire();
    expect(store.get(prompt.id).schedule.nextRunAt).toBe('2030-01-01T01:00:00.000Z');
    expect(await store.claimOccurrence(prompt.id, prompt.schedule.nextRunAt)).toBeNull();
    await store.init();
    await scheduler.start(new Date('2030-01-02T00:00:00.000Z'));
    expect((await scheduler.snapshotAfterReconciliation()).prompts[0].enabled).toBe(false);
    expect((await scheduler.snapshotAfterReconciliation()).runLog).toEqual([]);
    scheduler.stop();
  });

  it('resumes the original recurring cadence strictly in the future without catch-up', async () => {
    setSystemTime(new Date('2030-01-01T00:00:00.000Z'));
    const { store, cron, scheduler } = await sameChatScheduler();
    await store.create({ ...recurringPrompt('2030-01-01T01:00:00.000Z'), enabled: false }, 0);
    setSystemTime(new Date('2030-01-01T04:00:30.000Z'));
    const snapshot = await scheduler.setEnabled({ expectedRevision: 1, id: 'repeat', enabled: true });
    expect(snapshot.prompts[0]).toMatchObject({ enabled: true, schedule: { nextRunAt: '2030-01-01T05:00:00.000Z' } });
    expect(snapshot.runLog).toEqual([]);
    expect(cron.jobs).toHaveLength(1);
    scheduler.stop();
  });

  it('retains overdue paused one-offs and expired recurrence until their dates are edited', async () => {
    setSystemTime(new Date('2030-01-02T00:00:00.000Z'));
    const { store, scheduler } = await sameChatScheduler();
    await store.create({ ...recurringPrompt('2030-01-01T01:00:00.000Z'), enabled: false, schedule: { type: 'once', nextRunAt: '2030-01-01T01:00:00.000Z' } }, 0);
    expect((await scheduler.snapshotAfterReconciliation()).prompts).toHaveLength(1);
    await expect(scheduler.setEnabled({ expectedRevision: 1, id: 'repeat', enabled: true })).rejects.toThrow('Choose a future run time');
    await store.replace({ ...recurringPrompt('2030-01-01T01:00:00.000Z'), enabled: false, schedule: { ...recurringPrompt('2030-01-01T01:00:00.000Z').schedule, endAt: '2030-01-01T02:00:00.000Z' } }, 1);
    await expect(scheduler.setEnabled({ expectedRevision: 2, id: 'repeat', enabled: true })).rejects.toThrow('Update the end date');
    expect(store.get('repeat').enabled).toBe(false);
  });

  it('preserves a pause through editing and rejects stale revisions', async () => {
    setSystemTime(new Date('2030-01-01T00:00:00.000Z'));
    const { store, scheduler } = await sameChatScheduler();
    await store.create({ ...recurringPrompt('2030-01-01T01:00:00.000Z'), enabled: false }, 0);
    const edited = await scheduler.update({ expectedRevision: 1, id: 'repeat', scheduledPrompt: recurringDefinition('2030-01-01T02:00:00.000Z') });
    expect(edited.prompts[0].enabled).toBe(false);
    await expect(scheduler.setEnabled({ expectedRevision: 1, id: 'repeat', enabled: true })).rejects.toMatchObject({ status: 409 });
    expect(store.get('repeat').enabled).toBe(false);
  });

  it('retains a paused state if registration fails when resuming', async () => {
    setSystemTime(new Date('2030-01-01T00:00:00.000Z'));
    const { store, cron, scheduler } = await sameChatScheduler();
    const previous = { ...recurringPrompt('2030-01-01T01:00:00.000Z'), enabled: false };
    await store.create(previous, 0);
    setSystemTime(new Date('2030-01-01T04:00:30.000Z'));
    cron.schedule = () => { throw new Error('cron registration failed'); };
    await expect(scheduler.setEnabled({ expectedRevision: 1, id: 'repeat', enabled: true })).rejects.toThrow('cron registration failed');
    expect(store.get('repeat')).toEqual(previous);
  });
});
