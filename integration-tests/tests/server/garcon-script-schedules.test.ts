import { expect, test } from 'bun:test';
import { scriptPreset } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import { directScriptRunner, workflowDecision, setExecutorScriptRules, prepareScriptWorkspace, scriptKeywords } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

type ScheduleArguments = Record<string, string | number>;

const future = '2099-01-01T09:00:00.000Z';
const once = { at: future, busy: 'queue', body: 'Synthetic private reminder' };
const recurring = {
  at: future, every: '1h', end_at: '2099-02-01T09:00:00.000Z',
  busy: 'skip', body: 'Synthetic recurring reminder',
};

function scheduleChat(fixture: IntegrationFixture) {
  const chatId = fixture.newChatId();
  const run = directScriptRunner(fixture, chatId, 'schedule request');

  function call(operation: string, options?: ScheduleArguments) {
    return run(`return ${operation}(${scriptKeywords(options)})`);
  }

  async function write(operation: string, options: ScheduleArguments, revision: number, scheduleId?: string) {
    const result = await call(operation, options);
    expect(result.status).toBe('ok');
    expect(result.value).toEqual({
      revision, schedule_id: scheduleId ?? expect.any(String),
      ...(operation === 'create_schedule' ? { next_run_at: future } : {}),
    });
    const targetId = (result.value as { schedule_id: string }).schedule_id;
    expect(result.effects).toEqual([{ kind: 'workspace', operation, targetId, callIndex: 0, status: 'accepted' }]);
    return targetId;
  }

  async function read(operation: string, options: ScheduleArguments | undefined, value: object) {
    const result = await call(operation, options);
    expect(result).toMatchObject({ status: 'ok', effects: [] });
    expect(result.value).toEqual(value);
  }

  async function denied(operation: string, options?: ScheduleArguments) {
    expect(await call(operation, options)).toMatchObject({
      status: 'error', effects: [], error: { phase: 'host', code: 'PERMISSION_DENIED', callIndex: 0 },
    });
  }

  return { chatId, call, write, read, denied };
}

test('a scheduled prompt in an existing chat can ask for approval', async () => {
  await withIntegrationFixture('scheduled-script-approval', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { chatId, call } = scheduleChat(fixture);
    const match = { lastUserText: '<garcon-schedule-action>\nSynthetic scheduled review\n</garcon-schedule-action>' };
    const scheduled = openAi.holdNext(match);
    const at = new Date(Math.ceil((Date.now() + 15_000) / 60_000) * 60_000).toISOString();
    expect(await call('create_schedule', { at, body: 'Synthetic scheduled review' })).toMatchObject({ status: 'ok' });
    await openAi.waitForRequest(match, { timeoutMs: 90_000 });
    const receipt = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result') });
    expect(scheduled.releaseText('<garcon-script>\nreturn rename_chat("Reviewed")\n</garcon-script>')).toBe(true);
    await workflowDecision(client, chatId, undefined, 'deny')();
    const result = await withTimeout(receipt.received, 15_000, () => 'Missing schedule decision');
    expect(receipt.releaseText('Received.')).toBe(true);
    expect(result.lastUserText).toContain('USER_DENIED');
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ schedules: 'allow', manage_chats: 'ask' }) });
}, 120_000);

test('Python schedules enforce executor limits, chat scope and revisions', async () => {
  await withIntegrationFixture('script-schedules', async fixture => {
    const { client } = fixture;
    const owner = scheduleChat(fixture);
    const create = { ...once, expected_revision: 0 };
    await owner.read('list_schedules', undefined, { revision: 0, items: [], total: 0 });
    await owner.denied('create_schedule', create);
    expect(await client.getScheduledPrompts()).toEqual({ revision: 0, prompts: [], runLog: [] });

    await setExecutorScriptRules(fixture, { schedules: 'allow' });
    const schedule_id = await owner.write('create_schedule', create, 1);
    const id = { schedule_id };
    const first = await client.getScheduledPrompts();
    expect(first.prompts).toMatchObject([{ id: schedule_id, enabled: true, target: {
      type: 'existing-chat', chatId: owner.chatId, busyBehavior: 'queue',
    } }]);
    await setExecutorScriptRules(fixture, { schedules: 'deny' });
    const current = { ...id, expected_revision: 1 };
    await owner.denied('update_schedule', { ...current, ...recurring });
    await owner.denied('disable_schedule', current);
    await owner.denied('delete_schedule', current);
    expect(await client.getScheduledPrompts()).toEqual(first);
    await owner.read('get_schedule', id, { ...id, revision: 1, enabled: true, body: once.body, busy: once.busy, next_run_at: future });
    await owner.denied('create_schedule', { every: '1h' });
    await owner.denied('delete_schedule', { ...id, expected_revision: 1 });

    await setExecutorScriptRules(fixture, { schedules: 'allow' });
    const other = scheduleChat(fixture);
    await other.read('list_schedules', undefined, { revision: 1, items: [], total: 0 });
    await other.read('schedule_history', id, { items: [] });
    for (const result of [
      await other.call('get_schedule', id),
      await other.call('delete_schedule', { ...id, expected_revision: 1 }),
    ]) {
      expect(result).toMatchObject({ status: 'error', error: { phase: 'host' } });
      expect(JSON.stringify(result)).not.toContain(once.body);
      expect(JSON.stringify(result)).not.toContain(owner.chatId);
    }
    expect(await client.getScheduledPrompts()).toEqual(first);

    await owner.read('list_schedules', { limit: 1, offset: 0 }, {
      revision: 1, total: 1, items: [{ ...id, enabled: true, next_run_at: future }],
    });
    await owner.read('schedule_history', { ...id, limit: 1 }, { items: [] });
    expect(await owner.call('disable_schedule', { ...id, expected_revision: 0 })).toMatchObject({
      status: 'error', effects: [], error: { phase: 'host', code: 'SCHEDULE_REFUSED' },
    });
    expect(await client.getScheduledPrompts()).toEqual(first);
    await owner.write('disable_schedule', id, 2, schedule_id);
    const disabled = await client.getScheduledPrompts();
    expect(disabled.prompts[0]?.enabled).toBe(false);
    await setExecutorScriptRules(fixture, { schedules: 'deny' });
    await owner.denied('enable_schedule', { ...id, expected_revision: 2 });
    expect(await client.getScheduledPrompts()).toEqual(disabled);
    await setExecutorScriptRules(fixture, { schedules: 'allow' });
    for (const [operation, options] of [
      ['create_schedule', create],
      ['update_schedule', { ...id, expected_revision: 1, ...recurring }],
      ['enable_schedule', { ...id, expected_revision: 1 }],
      ['delete_schedule', { ...id, expected_revision: 1 }],
    ] as const) {
      expect(await owner.call(operation, options)).toMatchObject({
        status: 'error', effects: [], error: { phase: 'host', code: 'SCHEDULE_REFUSED' },
      });
      expect(await client.getScheduledPrompts()).toEqual(disabled);
    }
    await setExecutorScriptRules(fixture, { schedules: 'deny' });
    await owner.denied('enable_schedule', { ...id, expected_revision: 2 });
    await owner.denied('update_schedule', { ...id, expected_revision: 2, ...recurring });
    expect(await client.getScheduledPrompts()).toEqual(disabled);
    await setExecutorScriptRules(fixture, { schedules: 'allow' });
    await owner.write('update_schedule', { ...id, ...recurring }, 3, schedule_id);
    const updated = {
      ...id, body: recurring.body, busy: recurring.busy, next_run_at: future,
      interval_minutes: 60, end_at: recurring.end_at,
    };
    await owner.read('get_schedule', id, { ...updated, revision: 3, enabled: false });
    await owner.write('enable_schedule', id, 4, schedule_id);
    await owner.read('get_schedule', id, { ...updated, revision: 4, enabled: true });
    await owner.write('delete_schedule', id, 5, schedule_id);
    expect(await client.getScheduledPrompts()).toEqual({ revision: 5, prompts: [], runLog: [] });

    const relative = await owner.call('create_schedule', { every: '1h' });
    expect(relative.status).toBe('ok');
    const receipt = relative.value as { schedule_id: string, next_run_at: string, revision: number };
    expect(relative.effects).toEqual([{ kind: 'workspace', operation: 'create_schedule', targetId: receipt.schedule_id, callIndex: 0, status: 'accepted' }]);
    expect(receipt.revision).toBe(6);
    expect(typeof receipt.schedule_id).toBe('string');
    expect(typeof receipt.next_run_at).toBe('string');
    const relativeId = { schedule_id: receipt.schedule_id };
    const beforeInvalidWrites = await client.getScheduledPrompts();
    for (const body of ['end\r', 'invalid\u0001control', 'x'.repeat(64_420)]) {
      const definition = { every: '1h', body, expected_revision: 6 };
      for (const [operation, options] of [
        ['create_schedule', definition],
        ['update_schedule', { ...relativeId, ...definition }],
      ] as const) {
        expect(await owner.call(operation, options)).toMatchObject({
          status: 'error', effects: [], error: { code: 'INVALID_ARGUMENT' },
        });
        expect(await client.getScheduledPrompts()).toEqual(beforeInvalidWrites);
      }
    }
    await owner.read('list_schedules', undefined, {
      revision: 6, total: 1, items: [{ ...relativeId, enabled: true, next_run_at: receipt.next_run_at }],
    });
    await owner.read('get_schedule', relativeId, {
      ...receipt, enabled: true, body: '', busy: 'queue', interval_minutes: 60,
    });
    await owner.write('update_schedule', { ...relativeId, expected_revision: 6, ...once }, 7, receipt.schedule_id);
    await owner.read('get_schedule', relativeId, {
      ...relativeId, revision: 7, enabled: true, body: once.body, busy: once.busy, next_run_at: future,
    });
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace({ ...scriptPreset('off') }),
  });
}, 120_000);

test('list_schedules returns items, total and next_offset without a page wrapper', async () => {
  await withIntegrationFixture('script-schedule-pages', async fixture => {
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'schedule pages');
    await setExecutorScriptRules(fixture, { schedules: 'allow' });
    for (const body of ['first', 'second']) {
      const created = await run(`return create_schedule(after="30m", body="${body}")`);
      expect(created.status).toBe('ok');
    }
    const first = await run('return list_schedules(limit=1, offset=0)');
    expect(first).toMatchObject({
      status: 'ok',
      value: { total: 2, next_offset: 1, revision: expect.any(Number), items: [{ schedule_id: expect.any(String) }] },
    });
    const second = await run('return list_schedules(limit=1, offset=1)');
    expect(second).toMatchObject({
      status: 'ok',
      value: { total: 2, items: [{ schedule_id: expect.any(String) }] },
    });
    const firstValue = first.value as Record<string, unknown>;
    const secondValue = second.value as { items: Array<{ schedule_id: string }>; next_offset?: number };
    expect(secondValue.next_offset).toBeUndefined();
    for (const page of [firstValue, secondValue as unknown as Record<string, unknown>]) {
      for (const absent of ['page', 'has_more', 'offset', 'limit']) expect(page).not.toHaveProperty(absent);
    }
    expect((firstValue.items as Array<{ schedule_id: string }>)[0]?.schedule_id).not.toBe(secondValue.items[0]?.schedule_id);
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);
