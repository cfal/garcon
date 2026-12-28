import { expect, test } from 'bun:test';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import { completeScript, prepareScriptWorkspace, resultFromModelInput, workflowDecision } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

function scenario(name: string, exercise: (fixture: IntegrationFixture, id: string) => Promise<void>) {
  return withIntegrationFixture(name, async fixture => {
    const { preambles } = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
    const shipped = preambles.find(entry => entry.title === 'Script: garcon-manager');
    if (!shipped?.builtIn) throw new Error('Missing shipped manager preamble');
    await exercise(fixture, shipped.id);
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace({
      archive_child_chat: 'allow', archive_chat: 'allow', read_chats: 'allow', run_chats: 'allow',
      fork_chat: 'allow', preamble_data: 'allow',
    }),
  });
}

function manager(fixture: IntegrationFixture, id: string) {
  const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
  const chatId = fixture.newChatId();
  let sequence = 0;
  const run = async (script: string, pending?: () => Promise<void>) => {
    const content = `Synthetic manager request ${++sequence} of ${chatId}.`;
    const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
    const input = { chatId, content, projectPath: executionDirs.project, agent: directAgents.openAi };
    const turn = sequence === 1
      ? await client.startDirectChat({ ...input, orderedPreambleIds: [id] })
      : await client.runDirectChat(input);
    await withTimeout(request.received, 15_000, () => 'Missing manager request');
    return completeScript(fixture, chatId, turn.turnId, request, script, pending);
  };
  const value = async (script: string, pending?: () => Promise<void>) => {
    const result = await run(script, pending);
    expect(result).toMatchObject({ status: 'ok' });
    return result.value;
  };
  return { chatId, run, value };
}

type Turn = { chat_id: string; turn_id: string };

function holdTask({ fakeProviders: { openAi } }: IntegrationFixture, task: string) {
  return openAi.holdNext({ matchesLastUserText: text => text.endsWith(task) });
}

async function finish({ client }: IntegrationFixture, turn: Turn, request: ReturnType<typeof holdTask>, text: string) {
  const { lastUserText } = await withTimeout(request.received, 15_000, () => 'Missing member request');
  expect(request.releaseText(text)).toBe(true);
  expect((await client.waitForTurnTerminal(turn.chat_id, turn.turn_id)).type).toBe('agent-run-finished');
  return lastUserText;
}

const effectiveRules = async ({ client }: IntegrationFixture, chatId: string) =>
  (await client.get<ChatScriptPolicySnapshot>(`/api/v1/chats/script-permissions?chatId=${chatId}`)).effective;

test('a member starts, reports, takes a follow-up, is read, removed and restored', async () => {
  await scenario('script-manager-life', async (fixture, id) => {
    const { client, fakeProviders: { openAi } } = fixture;
    const lead = manager(fixture, id);
    const task = holdTask(fixture, 'Synthetic review task');
    const added = await lead.value(
      'return add_member("audit", "Synthetic review task", description="Owns inputs", profile="review")',
    ) as Turn;
    const { lastUserText } = await withTimeout(task.received, 15_000, () => 'Missing first member request');
    for (const text of ['report(body)', '# Review', 'Never invoke a skill', 'Responsibility: Owns inputs']) {
      expect(lastUserText).toContain(text);
    }
    expect(lastUserText).not.toContain('add_member');
    const { rules } = await effectiveRules(fixture, added.chat_id);
    expect(rules).toMatchObject({
      reply_parent: { value: 'allow' }, run_child_chats: { value: 'deny' }, read_chats: { value: 'deny' },
      send_message: { value: 'deny' }, preamble_data: { value: 'deny' },
    });
    expect(await lead.value('return member_status(["audit"])'))
      .toMatchObject([{ label: 'audit', status: { chat_id: added.chat_id, phase: 'running' } }]);

    const delivery = openAi.holdNext({ matchesLastUserText: text => text.includes('Synthetic finding') });
    expect(task.releaseText('<garcon-script>\nreport("Synthetic finding")\n</garcon-script>')).toBe(true);
    expect((await client.waitForTurnTerminal(added.chat_id, added.turn_id)).type).toBe('agent-run-finished');
    await withTimeout(delivery.received, 15_000, () => 'Missing report');
    const reported = client.markEvents();
    expect(delivery.releaseText('Report noted.')).toBe(true);
    await client.waitForTurnTerminal(lead.chatId, undefined, { afterIndex: reported });

    const followUp = holdTask(fixture, 'Synthetic follow-up');
    const next = await lead.value('return message_member("audit", "Synthetic follow-up")') as Turn;
    const notice = openAi.holdNext({ matchesLastUserText: text => text.includes('"turns":') });
    const { watch_id: watchId } = await lead.value('return watch_members(["audit"])') as { watch_id: string };
    await finish(fixture, next, followUp, 'Synthetic second answer');
    const noticed = await withTimeout(notice.received, 45_000, () => 'Missing watch notice');
    expect(resultFromModelInput(noticed.lastUserText)).toMatchObject({
      value: { watch_id: watchId, turns: [{ chat_id: added.chat_id, turn_id: next.turn_id, status: 'completed', text: 'Synthetic second answer' }] },
    });
    const cursor = client.markEvents();
    notice.releaseText('Notice noted.');
    await client.waitForTurnTerminal(lead.chatId, undefined, { afterIndex: cursor });
    expect(await lead.value('return read_member("audit")')).toMatchObject({ text: 'Synthetic second answer' });

    expect(await lead.value('return describe_member("audit", "Owns outputs")')).toMatchObject({ description: 'Owns outputs' });
    expect(await lead.value('return remove_member("audit")')).toEqual({ label: 'audit', archived: true });
    expect((await client.listChats()).sessions.find(chat => chat.id === added.chat_id)).toMatchObject({ isArchived: true });
    expect(await lead.value('return [message_member("audit", "Late"), add_member("audit", "Again"), roster()["members"]]'))
      .toMatchObject([{ error: 'This member is removed' }, { error: 'This label is taken' }, []]);
    expect(await lead.value('return restore_member("audit")')).toMatchObject({ chat_id: added.chat_id });
    const restored = holdTask(fixture, 'Synthetic work after restore');
    const last = await lead.value('return message_member("audit", "Synthetic work after restore")') as Turn;
    await finish(fixture, last, restored, 'Synthetic third answer');
    expect(await lead.value('return roster()')).toMatchObject({
      members: [{ label: 'audit', state: 'active', description: 'Owns outputs', turn_id: last.turn_id }],
    });
  });
}, 180_000);

test('a start whose block fails later is found by its reference and never repeated, also with a lost roster', async () => {
  await scenario('script-manager-recovery', async (fixture, id) => {
    const lead = manager(fixture, id);
    const task = holdTask(fixture, 'Synthetic single task');
    const failed = await lead.run('add_member("storage", "Synthetic single task", description="Owns storage")\nreturn 1 // 0');
    expect(failed).toMatchObject({ status: 'error', chatDataStatus: 'partlySaved' });
    const [{ chatId, turnId }] = failed.effects as [{ chatId: string; turnId: string }];
    await finish(fixture, { chat_id: chatId, turn_id: turnId }, task, 'Synthetic answer');
    expect(await lead.value('return chat_data["manager:members"]["storage"]["state"]')).toBe('starting');
    expect(await lead.value('return add_member("storage", "Synthetic single task")'))
      .toMatchObject({ error: 'This label is taken', chat_id: chatId });
    const { members } = await lead.value('chat_data.pop("manager:members")\nreturn roster()') as { members: object[] };
    expect(members).toMatchObject([{ label: 'storage', chat_id: chatId, state: 'active', description: 'Owns storage' }]);
    expect(members[0]).not.toHaveProperty('turn_id');
    expect(await lead.value('return read_member("storage")')).toMatchObject({ error: expect.stringContaining('unknown') });
    expect((await fixture.client.listChats()).sessions.filter(chat => chat.parentChatId === lead.chatId)).toHaveLength(1);
  });
}, 120_000);

test('two managers use the same label for different members, one without a way to report', async () => {
  await scenario('script-manager-two', async (fixture, id) => {
    const members: Turn[] = [];
    for (const [name, options] of [['first', ''], ['second', ', reply=False']] as const) {
      const lead = manager(fixture, id);
      const task = holdTask(fixture, `Synthetic ${name} task`);
      const member = await lead.value(`return add_member("review", "Synthetic ${name} task"${options})`) as Turn;
      const prompt = await finish(fixture, member, task, `Synthetic ${name} answer`);
      expect(prompt.includes('report(body)')).toBe(name === 'first');
      expect(await lead.value('return [roster()["members"], read_member("review")]')).toMatchObject([
        [{ label: 'review', chat_id: member.chat_id }], { text: `Synthetic ${name} answer` },
      ]);
      members.push(member);
    }
    expect(members[0]!.chat_id).not.toBe(members[1]!.chat_id);
    expect(await effectiveRules(fixture, members[1]!.chat_id)).toMatchObject({ enabled: false });
  });
}, 120_000);

test('a stored profile field changes a shipped profile in another chat until it is deleted', async () => {
  await scenario('script-manager-profiles', async (fixture, id) => {
    const lead = manager(fixture, id);
    await lead.value('return save_member_profile("find", common=False, reply=False)', workflowDecision(fixture.client, lead.chatId));
    const other = manager(fixture, id);
    for (const [label, changed] of [['one', true], ['two', false]] as const) {
      const task = holdTask(fixture, `Synthetic search ${label}`);
      const member = await other.value(`return add_member("${label}", "Synthetic search ${label}", profile="find")`) as Turn;
      const prompt = await finish(fixture, member, task, 'Synthetic result');
      expect(prompt).toContain('# Find');
      expect(prompt.includes('Never invoke a skill')).toBe(!changed);
      expect(prompt.includes('report(body)')).toBe(!changed);
      if (changed) {
        await lead.value('return delete_member_profile("find")', workflowDecision(fixture.client, lead.chatId));
      }
    }
  });
}, 120_000);

test('a fork of a member works on its own assignment and is watched as an independent chat', async () => {
  await scenario('script-manager-fork', async (fixture, id) => {
    const lead = manager(fixture, id);
    const task = holdTask(fixture, 'Synthetic original task');
    const original = await lead.value('return add_member("storage", "Synthetic original task")') as Turn;
    await finish(fixture, original, task, 'Synthetic original answer');
    expect(await lead.value('return fork_member("copy", chat_id())')).toMatchObject({ error: expect.stringContaining('cannot be forked') });
    const fork = await lead.value('return fork_member("copy", "storage", allow_handoff_fork=True)') as { chat_id: string };
    expect(fork.chat_id).not.toBe(original.chat_id);
    const forkTask = holdTask(fixture, 'Synthetic fork task');
    const work = await lead.value('return message_member("copy", "Synthetic fork task")') as Turn;
    expect(work.chat_id).toBe(fork.chat_id);
    expect(await finish(fixture, work, forkTask, 'Synthetic fork answer')).toContain('This chat is a copy');
    expect(await lead.value('return read_member("copy")')).toMatchObject({ text: 'Synthetic fork answer' });
    expect(await lead.value('return roster()')).toMatchObject({
      members: [{ label: 'copy', source: original.chat_id, state: 'active', phase: 'idle' }, { label: 'storage' }],
    });
    const running = holdTask(fixture, 'Synthetic longer fork task');
    const longer = await lead.value('return message_member("copy", "Synthetic longer fork task")') as Turn;
    expect(await lead.value('return remove_member("copy")')).toMatchObject({ error: expect.stringContaining('working') });
    await finish(fixture, longer, running, 'Synthetic longer answer');
    expect(await lead.value('return remove_member("copy")')).toMatchObject({ archived: true });
    expect(await lead.value('return restore_member("copy")')).toMatchObject({ chat_id: fork.chat_id });
  });
}, 120_000);
