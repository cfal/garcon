import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ScriptDefaults } from '../../../contract/script-permissions.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { allowWorkspaceReads, directScriptRunner, setChatScriptRules } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

const future = '2099-01-01T09:00:00.000Z';
const once = { at: future, busy: 'queue', body: 'Synthetic private reminder' };
const recurring = {
  at: future, every: '1h', end_at: '2099-02-01T09:00:00.000Z',
  busy: 'skip', body: 'Synthetic recurring reminder',
};

function scheduleChat(fixture: IntegrationFixture) {
  const chatId = fixture.newChatId();
  const run = directScriptRunner(fixture, chatId);

  function rules(rules: ScriptDefaults) {
    return setChatScriptRules(fixture, chatId, rules);
  }

  function call(operation: string, options?: object) {
    return run(sequence => ({
      source: `return ${operation}(${options ? JSON.stringify(options) : ''})`,
      content: `Synthetic schedule request ${sequence}`,
      missingResult: `Missing result for ${operation}`,
      malformedResult: `Malformed result for ${operation}`,
    }));
  }

  async function write(operation: string, options: object, revision: number, scheduleId?: string) {
    const result = await call(operation, options);
    expect(result.status).toBe('ok');
    expect(result.value).toEqual({
      revision, schedule_id: scheduleId ?? expect.any(String),
      ...(operation === 'create_schedule' ? { next_run_at: future } : {}),
    });
    expect(result.effects).toEqual([{ kind: 'workspace', operation, callIndex: 0, status: 'accepted' }]);
    return (result.value as { schedule_id: string }).schedule_id;
  }

  async function read(operation: string, options: object | undefined, value: object) {
    const result = await call(operation, options);
    expect(result).toMatchObject({ status: 'ok', effects: [] });
    expect(result.value).toEqual(value);
  }

  async function denied(operation: string, options?: object) {
    expect(await call(operation, options)).toMatchObject({
      status: 'error', effects: [], error: { phase: 'host', code: 'PERMISSION_DENIED', callIndex: 0 },
    });
  }

  return { chatId, rules, call, write, read, denied };
}

test('Python schedules enforce executor limits, chat scope and revisions', async () => {
  await withIntegrationFixture('script-schedules', async fixture => {
    const { client } = fixture;
    const owner = scheduleChat(fixture);
    const create = { ...once, expected_revision: 0 };
    await owner.denied('list_schedules');
    await owner.denied('create_schedule', create);
    expect(await client.getScheduledPrompts()).toEqual({ revision: 0, prompts: [], runLog: [] });
    await allowWorkspaceReads(fixture);

    await owner.rules({ schedule: 'deny', manage_schedules: 'allow' });
    await owner.denied('create_schedule', create);
    await owner.rules({ read_schedules: 'deny', manage_schedules: 'allow' });
    const schedule_id = await owner.write('create_schedule', create, 1);
    const id = { schedule_id };
    const first = await client.getScheduledPrompts();
    expect(first.prompts).toMatchObject([{ id: schedule_id, enabled: true, target: {
      type: 'existing-chat', chatId: owner.chatId, busyBehavior: 'queue',
    } }]);
    await owner.denied('get_schedule', id);
    await owner.rules({ read_schedules: 'allow', manage_schedules: 'deny' });
    await owner.read('get_schedule', id, { ...id, revision: 1, enabled: true, body: once.body, busy: once.busy, next_run_at: future });
    await owner.denied('create_schedule', { every: '1h' });
    await owner.denied('delete_schedule', { ...id, expected_revision: 1 });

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

    await owner.rules({ read_schedules: 'allow', manage_schedules: 'allow' });
    await owner.read('list_schedules', { limit: 1, offset: 0 }, {
      revision: 1, total: 1, items: [{ ...id, enabled: true, next_run_at: future }],
    });
    await owner.read('schedule_history', { ...id, limit: 1 }, { items: [] });
    expect(await owner.call('disable_schedule', { ...id, expected_revision: 0 })).toMatchObject({
      status: 'error', effects: [], error: { phase: 'host', code: 'SCHEDULE_REFUSED' },
    });
    expect(await client.getScheduledPrompts()).toEqual(first);
    await owner.write('disable_schedule', { ...id, expected_revision: 1 }, 2, schedule_id);
    const disabled = await client.getScheduledPrompts();
    expect(disabled.prompts[0]?.enabled).toBe(false);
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
    await owner.rules({ schedule: 'deny', manage_schedules: 'allow' });
    await owner.denied('enable_schedule', { ...id, expected_revision: 2 });
    await owner.denied('update_schedule', { ...id, expected_revision: 2, ...recurring });
    expect(await client.getScheduledPrompts()).toEqual(disabled);
    await owner.rules({ schedule: 'allow', manage_schedules: 'allow' });
    await owner.write('update_schedule', { ...id, expected_revision: 2, ...recurring }, 3, schedule_id);
    const updated = {
      ...id, body: recurring.body, busy: recurring.busy, next_run_at: future,
      interval_minutes: 60, end_at: recurring.end_at,
    };
    await owner.read('get_schedule', id, { ...updated, revision: 3, enabled: false });
    await owner.write('enable_schedule', { ...id, expected_revision: 3 }, 4, schedule_id);
    await owner.read('get_schedule', id, { ...updated, revision: 4, enabled: true });
    await owner.write('delete_schedule', { ...id, expected_revision: 4 }, 5, schedule_id);
    expect(await client.getScheduledPrompts()).toEqual({ revision: 5, prompts: [], runLog: [] });

    const relative = await owner.call('create_schedule', { every: '1h' });
    expect(relative.status).toBe('ok');
    expect(relative.effects).toEqual([{ kind: 'workspace', operation: 'create_schedule', callIndex: 0, status: 'accepted' }]);
    const receipt = relative.value as { schedule_id: string, next_run_at: string, revision: number };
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
    prepareControllerWorkspace: async ({ workspace }) => {
      await seedCurrentWorkspace(workspace);
      await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
        scriptPermissions: {
          scriptsEnabled: true,
          scriptDefaults: { read_schedules: 'allow', manage_schedules: 'allow', schedule: 'allow' },
          localScriptLimits: { allowWorkspaceReads: false },
          cliDefaults: { rules: {}, scope: 'this-executor' },
        },
      }));
    },
  });
}, 120_000);
