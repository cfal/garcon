import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'bun:test';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { isRecord } from '../../../contract/json.js';
import type { PreambleDataResponse } from '../../../contract/preamble-data.js';
import type { PreamblesSnapshot, ScriptPreamblePreview } from '../../../contract/preambles.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { acceptedEffectTurnId, completeScript, directScriptRunner, resultFromModelInput, workflowDecision, waitForApproval, prepareScriptWorkspace, setExecutorScriptRules } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const catalog = '/api/v1/preambles';
const library = `def private_label():
    return "original"

def remember():
    chat_data["label"] = private_label()
    return chat_data["label"]

def stored_label():
    return chat_data["label"]

def recall():
    return stored_label()

def announce():
    add_row(body=private_label())
    return private_label()

def delegate(task):
    return start_child_chat(prompt=task, preambles=["self:member"], script_permissions={
        "reply_parent": "allow"
    })

def report(body):
    return reply_parent(private_label() + body)

preamble(name="Synthetic team", groups={
    "default": {"guidance": "Coordinate {{chat_id}}", "exports": [remember, recall, announce, delegate]},
    "member": {"guidance": "Review {{chat_id}}", "exports": [report]},
    "stateful": {"exports": [recall]},
})`;

const other = `def private_label():
    return "other"

def identify():
    return private_label()

preamble(name="Second team", groups={
    "default": {"exports": [identify]},
    "member": {"guidance": "Different member role"},
})`;

function scenario(name: string, exercise: (fixture: IntegrationFixture) => Promise<void>) {
  return withIntegrationFixture(name, exercise, {
    prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }, 'all-executors'),
  });
}

async function save({ client }: IntegrationFixture, title: string, script: string, id?: string) {
  const { revision: expectedRevision } = await client.get<PreamblesSnapshot>(catalog);
  const preamble = { enabled: true, title, content: '', script, scope: { type: 'global' } };
  type Saved = { snapshot: PreamblesSnapshot };
  const { snapshot } = id
    ? await client.put<Saved>(catalog, { expectedRevision, id, preamble })
    : await client.post<Saved>(catalog, { expectedRevision, preamble });
  const entry = snapshot.preambles.find(item => item.title === title);
  if (!entry) throw new Error(`Missing saved preamble ${title}`);
  expect(entry).toMatchObject({ script, content: '' });
  return entry.id;
}

function scripts(fixture: IntegrationFixture, chatId: string) {
  let sequence = 0;
  return async (source: string, orderedPreambleIds?: string[], pending?: () => Promise<void>) => {
    const { client, fakeProviders: { openAi } } = fixture;
    const content = `Synthetic invocation ${++sequence}.`;
    const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
    const input = { chatId, content, agent: fixture.directAgents.openAi };
    const turn = orderedPreambleIds
      ? await client.startDirectChat({ ...input, projectPath: fixture.executionDirs.project, orderedPreambleIds })
      : await client.runDirectChat(input);
    if (!turn.turnId) throw new Error('Direct script invocation omitted its turn ID.');
    const { lastUserText } = await withTimeout(request.received, 15_000, () => 'Missing script prompt');
    return { prompt: lastUserText, result: await completeScript(fixture, chatId, turn.turnId, request, source, pending) };
  };
}

test('script preambles preview, isolate helpers and restore selected exports and chat_data after restart', async () => {
  await scenario('script-library-restart', async fixture => {
    const preview = await fixture.client.post<ScriptPreamblePreview>(`${catalog}/preview`, { script: library });
    expect(preview).toMatchObject({
      name: 'Synthetic team',
      groups: {
        default: {
          guidance: 'Coordinate {{chat_id}}',
          signatures: ['remember()', 'recall()', 'announce()', 'delegate(task)'],
        },
        member: { guidance: 'Review {{chat_id}}', signatures: ['report(body)'], exports: ['report'] },
      },
    });
    const id = await save(fixture, 'Synthetic team', library);
    const filler = 'Review evidence. '.repeat(11_000);
    const largeOther = `GUIDE = """${filler}"""\n${other.replace('return "other"', 'return "other:" + str(len(GUIDE))')}`;
    expect(new TextEncoder().encode(largeOther).byteLength).toBeGreaterThan(128 * 1024);
    const second = await save(fixture, 'Second team', largeOther);
    const chatId = fixture.newChatId();
    const run = scripts(fixture, chatId);
    const { prompt, result } = await run('return [remember(), identify()]', [id, second]);
    expect(prompt).toContain(`Coordinate ${chatId}`);
    expect(prompt).toContain('delegate(task)');
    for (const hidden of ['private_label', 'report(body)', `Review ${chatId}`, 'self:member']) {
      expect(prompt).not.toContain(hidden);
    }
    expect(result).toMatchObject({ status: 'ok', value: ['original', `other:${filler.length}`] });
    for (const source of ['return private_label()', 'return report("hidden")']) {
      expect((await run(source)).result).toMatchObject({ status: 'error', effects: [] });
    }
    await fixture.restartGarcon();
    expect((await run('return [recall(), identify()]')).result).toMatchObject({
      status: 'ok', value: ['original', `other:${filler.length}`],
    });
  });
}, 90_000);

test('executor Off omits selected Script role guidance', async () => {
  await scenario('script-role-off', async fixture => {
    const id = await save(fixture, 'Synthetic team', library);
    const chatId = fixture.newChatId();
    await setExecutorScriptRules(fixture, 'off');
    const request = fixture.fakeProviders.openAi.holdNext({});
    const turn = await fixture.client.startDirectChat({
      chatId, content: 'Check guidance', agent: fixture.directAgents.openAi,
      projectPath: fixture.executionDirs.project, orderedPreambleIds: [id],
    });
    const { lastUserText } = await withTimeout(request.received, 15_000, () => 'Missing prompt');
    request.releaseText('Done');
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
    expect(lastUserText).not.toContain(`Coordinate ${chatId}`);
    expect(lastUserText).not.toContain('delegate(task)');
  });
}, 90_000);

test('invalid declarations and invalid or missing child roles fail before launch', async () => {
  await scenario('script-library-invalid', async fixture => {
    const { client } = fixture;
    for (const script of [
      library.replace('[report]', '[absent]'),
      'reply_parent("invalid")\n' + library,
      library.replace('return reply_parent(private_label() + body)', 'return reply_parent()'),
      library.replace('return reply_parent(private_label() + body)', 'tickets.clear = 1'),
    ]) {
      const error = await rejectionOf(client.post(`${catalog}/preview`, { script }));
      expect(error).toMatchObject({ status: 400, body: { errorCode: 'PREAMBLE_VALIDATION_FAILED' } });
    }
    const id = await save(fixture, 'Synthetic team', library);
    const parent = fixture.newChatId();
    const run = scripts(fixture, parent);
    const invalid = [
      [`${id}:missing`], [`${id}:Bad`], [`${id}:default`], [id, `${id}:member`], ['self:member'],
    ];
    for (const [index, selections] of invalid.entries()) {
      const source = `return start_child_chat(prompt="Invalid child", preambles=${JSON.stringify(selections)})`;
      expect((await run(source, index === 0 ? [id] : undefined)).result).toMatchObject({ status: 'error', effects: [] });
    }
    expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);
    expect(fixture.fakeProviders.openAi.requests().some(request => request.lastUserText.includes('Invalid child'))).toBeFalse();
  });
}, 90_000);

test('start_child_chat refuses a script role when scripts are off for either role', async () => {
  await scenario('script-library-child-policy', async fixture => {
    const id = await save(fixture, 'Synthetic team', library);
    const parent = fixture.newChatId();
    const run = scripts(fixture, parent);
    const cases = [
      { group: 'member', permissions: 'off' },
      { group: 'stateful', permissions: 'off' },
    ];
    for (const [index, { group, permissions }] of cases.entries()) {
      const prompt = `Refused synthetic ${group} task`;
      const source = `return start_child_chat(prompt="${prompt}", preambles=["${id}:${group}"], script_permissions=${JSON.stringify(permissions)})`;
      const { result } = await run(source, index === 0 ? [id] : undefined);
      expect(result).toMatchObject({
        status: 'error', error: { function: 'start_child_chat', code: 'START_REFUSED' }, effects: [],
      });
      expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);
      const requests = fixture.fakeProviders.openAi.requests();
      expect(requests.some(request => request.lastUserText.includes(prompt))).toBeFalse();
    }
  });
}, 90_000);

test('self resolves the exporting file on the first child input and only a bound member can reply', async () => {
  await scenario('script-library-member', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const id = await save(fixture, 'Synthetic team', library);
    const second = await save(fixture, 'Second team', other);
    const parent = fixture.newChatId();
    const childRequest = openAi.holdNext({ matchesLastUserText: text => text.endsWith('Synthetic review.') });
    const { result } = await scripts(fixture, parent)('return delegate("Synthetic review.")', [second, id]);
    expect(result).toMatchObject({ status: 'ok' });
    const child = (await client.listChats()).sessions.find(chat => chat.parentChatId === parent);
    if (!child) throw new Error('Missing delegated member');
    expect(result.value).toMatchObject({ chat_id: child.id });
    expect(result.value).not.toHaveProperty('turn_id');
    const turnId = acceptedEffectTurnId(result);
    const { lastUserText } = await withTimeout(childRequest.received, 15_000, () => 'Missing first member request');
    expect(lastUserText).toContain(`Review ${child.id}`);
    expect(lastUserText).toContain('report(body)');
    for (const hidden of ['Different member role', 'Coordinate', 'delegate(task)', 'private_label', 'identify()']) {
      expect(lastUserText).not.toContain(hidden);
    }
    const delivery = openAi.holdNext({ matchesLastUserText: text => text.includes('original findings') });
    const parentCursor = client.markEvents();
    const receipt = await completeScript(fixture, child.id, turnId, childRequest, 'return report(" findings")');
    expect(receipt).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    expect(receipt.value).not.toHaveProperty('turn_id');
    const reply = await withTimeout(delivery.received, 15_000, () => 'Missing parent delivery');
    expect(reply.lastUserText).toContain(`<garcon-message from="${child.id}">\noriginal findings\n</garcon-message>`);
    expect(delivery.releaseText('Review received.')).toBe(true);
    expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: parentCursor })).type).toBe('agent-run-finished');
    const policy = await client.get<ChatScriptPolicySnapshot>(`/api/v1/chats/script-permissions?chatId=${child.id}`);
    expect(policy.effective.rules).toMatchObject({
      send_message: { value: 'deny' }, run_child_chats: { value: 'deny' },
    });
    const member = scripts(fixture, child.id);
    for (const source of ['return remember()', 'return private_label()']) {
      expect((await member(source)).result).toMatchObject({ status: 'error', effects: [] });
    }
    const unrelated = scripts(fixture, fixture.newChatId());
    const denied = await unrelated('return report(" unbound")', [`${id}:member`]);
    expect(denied.result).toMatchObject({ status: 'error', error: { function: 'reply_parent', code: 'DELIVERY_REFUSED' }, effects: [] });
  });
}, 90_000);

test('a committed missing member role blocks even a simple script until the role is restored', async () => {
  await scenario('script-library-missing-member', async fixture => {
    const source = `def member_name():
    return "reviewer"

preamble(name="Role recovery", groups={
    "default": {"guidance": "Default guidance"},
    "member": {"exports": [member_name]},
})`;
    const id = await save(fixture, 'Role recovery', source);
    const chatId = fixture.newChatId();
    const run = scripts(fixture, chatId);
    const selected = [`${id}:member`];
    const success = { status: 'ok', value: 'reviewer', effects: [] };
    expect((await run('return member_name()', selected)).result).toMatchObject(success);
    await save(fixture, 'Role recovery', source.replace('"member":', '"alternate":'), id);
    const { result } = await run('return 42');
    expect(result).toMatchObject({ status: 'error', error: { code: 'PREAMBLE_UNAVAILABLE' }, effects: [] });
    const target = await fixture.client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${chatId}`);
    expect(target.selection.orderedPreambleIds).toEqual(selected);
    await save(fixture, 'Role recovery', source, id);
    expect((await run('return member_name()')).result).toMatchObject(success);
  });
}, 90_000);

test('one-line scripts identify the edited library when private helpers fail on the same line', async () => {
  await scenario('script-library-error-line', async fixture => {
    const source = (name: string, key: string) => `def lookup(key):
    labels = {"known": "reviewer"}
    return labels[key]

def ${name}():
    chat_id()
    return lookup("${key}")

preamble(name="${name}", groups={"default": {"exports": [${name}]}})`;
    const member = await save(fixture, 'member_name', source('member_name', 'known'));
    const leader = await save(fixture, 'leader_name', source('leader_name', 'known'));
    const run = scripts(fixture, fixture.newChatId());
    const initial = await run('return [member_name(), leader_name()]', [member, leader]);
    expect(initial.result).toMatchObject({ status: 'ok', value: ['reviewer', 'reviewer'] });
    for (const [expression, line] of [['str({})', 2], ['"bad" % 1', 2]] as const) {
      const { result } = await run(`member_name()\nreturn ${expression}`);
      expect(result).toMatchObject({ status: 'error', error: { code: 'INVALID_ARGUMENT', line }, effects: [] });
      expect((result.error as { message: string }).message).not.toContain(`${member}.py`);
    }
    expect((await run('member_name()\nreturn (1, 2)')).result).toMatchObject({ status: 'ok', value: [1, 2] });
    await save(fixture, 'member_name', source('member_name', 'missing'), member);
    await save(fixture, 'leader_name', source('leader_name', 'missing'), leader);
    for (const [name, failing, otherId] of [
      ['leader_name', leader, member],
      ['member_name', member, leader],
    ] as const) {
      const { result } = await run(`return ${name}()`);
      expect(result).toMatchObject({
        status: 'error', error: { phase: 'runtime', code: 'RUNTIME', line: 3 }, effects: [],
      });
      if (!isRecord(result.error) || typeof result.error.message !== 'string') {
        throw new Error('Missing library runtime error message');
      }
      expect(result.error.message).toContain(`${failing}.py`);
      expect(result.error.message).not.toContain(`${otherId}.py`);
    }
  });
}, 90_000);

const policyRoute = '/api/v1/chats/script-permissions';

async function waitForRowApproval({ client }: IntegrationFixture, chatId: string) {
  const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${policyRoute}?chatId=${chatId}`));
  expect(approval.operation.summary).toBe('Append a display-only transcript row');
  return approval.approvalId;
}

async function announcementTarget(fixture: IntegrationFixture) {
  const recipient = fixture.newChatId();
  const turn = await fixture.client.startDirectChat({
    chatId: recipient, content: 'Receive progress notes', projectPath: fixture.executionDirs.project,
    agent: fixture.directAgents.openAi,
  });
  await fixture.client.waitForTurnTerminal(recipient, turn.turnId);
  const source = library.replace('add_row(body=', `add_chat_row(chat_id="${recipient}", body=`);
  return { recipient, source };
}

test('removing a selection withdraws the pending approval without appending a row', async () => {
  await scenario('script-library-deselect', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const { recipient, source } = await announcementTarget(fixture);
    const id = await save(fixture, 'Synthetic team', source);
    const chatId = fixture.newChatId();
    const content = 'Synthetic pending announcement.';
    const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
    const turn = await client.startDirectChat({
      chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
      orderedPreambleIds: [id],
    });
    if (!turn.turnId) throw new Error('Missing announcement turn ID');
    await withTimeout(request.received, 15_000, () => 'Missing announcement prompt');
    expect(request.releaseText('<garcon-script>\nreturn announce()\n</garcon-script>')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    await waitForRowApproval(fixture, chatId);
    const route = '/api/v1/chats/preambles';
    const target = await client.get<ChatPreambleSelectionTargetResponse>(`${route}?chatId=${chatId}`);
    const saved = await client.put(route, {
      chatId, transcriptViewId: target.transcriptViewId, expectedRevision: target.selection.revision,
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds: [],
    });
    expect(saved).toMatchObject({ status: 'updated', selection: { orderedPreambleIds: [] } });
    const readPolicy = () => client.get<ChatScriptPolicySnapshot>(`${policyRoute}?chatId=${chatId}`);
    const deadline = Date.now() + 10_000;
    let policy = await readPolicy();
    while (policy.approval && Date.now() < deadline) {
      await Bun.sleep(25);
      policy = await readPolicy();
    }
    expect(policy.approval).toBeNull();
    const { result } = await scripts(fixture, chatId)('return 42');
    expect(result).toMatchObject({ status: 'ok', value: 42, effects: [] });
    const rows = (await client.getMessages(recipient)).messages.filter(entry => entry.message.type === 'cli-row');
    expect(rows).toHaveLength(0);
    expect(openAi.requests().filter(request => request.lastUserText.startsWith('<garcon-script-result'))).toHaveLength(1);
  });
}, 90_000);

test('an approval replays the original library and the next invocation loads the edit', async () => {
  await scenario('script-library-approval', async fixture => {
    const { client } = fixture;
    const { recipient, source } = await announcementTarget(fixture);
    const id = await save(fixture, 'Synthetic team', source);
    const chatId = fixture.newChatId();
    const run = scripts(fixture, chatId);
    const { result } = await run('return announce()', [id], async () => {
      const approvalId = await waitForRowApproval(fixture, chatId);
      await save(fixture, 'Synthetic team', source.replace('"original"', '"edited"'), id);
      await client.post(`${policyRoute}/decision`, { chatId, approvalId, decision: 'allow-once' });
    });
    expect(result).toMatchObject({ status: 'ok', value: 'original' });
    const rows = (await client.getMessages(recipient)).messages.filter(entry => entry.message.type === 'cli-row');
    expect(rows).toMatchObject([{ message: { content: 'original' } }]);
    expect((await run('return remember()')).result).toMatchObject({ status: 'ok', value: 'edited' });
  });
}, 90_000);

const settingsLibrary = `def read_setting(key):
    return get_preamble_data(key, default="missing")

def change_setting(key, value):
    set_preamble_data(key, value)
    return get_preamble_data(key)

def remove_setting(key):
    delete_preamble_data(key)
    return get_preamble_data(key, default="missing")

preamble(name="Shared settings", groups={
    "default": {"exports": [change_setting, remove_setting]},
    "reader": {"exports": [read_setting]}
})`;

test('direct API preamble writes require approval even with Allow', async () => {
  await withIntegrationFixture('script-data-allow', async fixture => {
    const { client } = fixture;
    const id = await save(fixture, 'Shared settings', settingsLibrary);
    const writer = fixture.newChatId();
    const run = scripts(fixture, writer);
    const data = `${catalog}/data`;
    const approve = workflowDecision(client, writer, card => {
      expect(card.allowsSession).toBe(false);
      expect(card.operation.summary).toContain('Shared settings');
      expect(card.operation.details).toEqual(['Key: "model"', 'Old value: Absent', 'New value: "first"']);
    });
    expect((await run('return change_setting("model", "first")', [id], approve)).result)
      .toMatchObject({ status: 'ok', value: 'first' });
    const read = scripts(fixture, fixture.newChatId());
    expect((await read('return read_setting("model")', [`${id}:reader`])).result)
      .toMatchObject({ status: 'ok', value: 'first' });
    const update = workflowDecision(client, writer, async card => {
      expect(card.operation.details).toContain('Old value: "first"');
      await client.put(data, { id, key: 'model', expected: { type: 'text', text: 'first' }, value: { type: 'text', text: 'other' } });
    });
    expect((await run('return change_setting("model", "second")', undefined, update)).result)
      .toMatchObject({ status: 'error', error: { code: 'PREAMBLE_DATA_CHANGED' } });
    expect((await read('return read_setting("model")')).result).toMatchObject({ value: 'other' });
    expect((await run('return remove_setting("model")', undefined, workflowDecision(client, writer))).result)
      .toMatchObject({ status: 'ok', value: 'missing' });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ preamble_data: 'allow' }) });
}, 90_000);

test('a tool-running chat in Bypass writes without a card when preamble data is allowed', async () => {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('script-data-bypass', async fixture => {
      const id = await save(fixture, 'Shared settings', settingsLibrary);
      const chatId = fixture.newChatId();
      claude.model.scriptTurn([claudeText('<garcon-script>\nreturn change_setting("model", "small")\n</garcon-script>')]);
      const receipt = claude.model.scriptHeldTurn([claudeText('Saved')]);
      const turn = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Save setting', permissionMode: 'bypassPermissions',
        }),
        orderedPreambleIds: [id],
      });
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      const result = await withTimeout(receipt.requested, 30_000, () => 'Missing preamble write result');
      receipt.release();
      expect(resultFromModelInput(result.lastUserText)).toMatchObject({ status: 'ok', value: 'small' });
      await fixture.client.waitForProcessing(chatId, false);
      claude.model.assertSettled();
    }, {
      serverEnvironment: claude.serverEnvironment,
      prepareControllerWorkspace: prepareScriptWorkspace({ preamble_data: 'allow' }),
    });
  } finally {
    claude.dispose();
  }
}, 90_000);

test('a stale second key is refused before presenting another approval', async () => {
  await withIntegrationFixture('script-data-stale', async fixture => {
    const { client } = fixture;
    const id = await save(fixture, 'Shared settings', settingsLibrary);
    const chatId = fixture.newChatId();
    const approve = workflowDecision(client, chatId, async card => {
      expect(card.operation.details).toEqual(['Key: "first"', 'Old value: Absent', 'New value: "one"']);
      await client.put(catalog + '/data', {
        id, key: 'next', expected: null, value: { type: 'text', text: 'other' },
      });
    });
    const { result } = await scripts(fixture, chatId)(
      'change_setting("first", "one")\nreturn change_setting("next", "two")', [id], approve,
    );
    expect(result).toMatchObject({ status: 'error', error: { code: 'PREAMBLE_DATA_CHANGED' } });
    const stored = await client.post<PreambleDataResponse>(catalog + '/data', { id });
    if (stored.state !== 'ready') throw new Error(stored.error);
    expect(Object.fromEntries(stored.entries.map(({ key, value }) => [key, value.text]))).toEqual({
      first: 'one', next: 'other',
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ preamble_data: 'ask' }) });
}, 60_000);

test('script preamble guidance and functions carry across direct handoff and fork', async () => {
  await withIntegrationFixture('script-preamble-handoff-fork', async fixture => {
    const { client, directAgents, fakeProviders: { anthropic, openAi } } = fixture;
    const id = await save(fixture, 'Synthetic team', library);
    const chatId = fixture.newChatId();
    const first = anthropic.holdNext({ model: directAgents.anthropic.provider.model });
    const start = await client.startDirectChat({
      chatId, content: 'Start on anthropic', projectPath: fixture.executionDirs.project,
      agent: directAgents.anthropic, orderedPreambleIds: [id],
    });
    await first.received;
    expect(first.releaseText('Synthetic first reply')).toBe(true);
    await client.waitForTurnTerminal(chatId, start.turnId);

    const switchedContent = 'After agent switch';
    const switched = openAi.holdNext({ matchesLastUserText: text => text.endsWith(switchedContent) });
    const handoff = await client.handoffDirectChat({ chatId, content: switchedContent, agent: directAgents.openAi });
    const firstSwitch = await withTimeout(switched.received, 15_000, () => 'Missing handoff request');
    expect(firstSwitch.lastUserText).toContain(`Coordinate ${chatId}`);
    expect(await completeScript(fixture, chatId, handoff.turnId, switched, 'return remember()'))
      .toMatchObject({ status: 'ok', value: 'original' });

    const fork = fixture.newChatId();
    await client.forkChat({ sourceChatId: chatId, chatId: fork });
    const afterFork = await scripts(fixture, fork)('return remember()');
    expect(afterFork.prompt).toContain(`Coordinate ${fork}`);
    expect(afterFork.result).toMatchObject({ status: 'ok', value: 'original' });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('a changed preamble cannot read defaults from an older pinned export', async () => {
  await scenario('script-data-edited', async fixture => {
    const { recipient } = await announcementTarget(fixture);
    const id = await save(fixture, 'Shared settings', settingsLibrary);
    const chatId = fixture.newChatId();
    const run = scripts(fixture, chatId);
    const approve = workflowDecision(fixture.client, chatId, async () => {
      await save(fixture, 'Shared settings', settingsLibrary.replace('"missing"', '"edited"'), id);
    });
    const { result } = await run(
      `add_chat_row(chat_id="${recipient}", body="Example")\nreturn read_setting("key")`,
      [id + ':reader'], approve,
    );
    expect(result).toMatchObject({ status: 'error', error: { message: expect.stringContaining('Check completed effects before retrying.') } });
    expect((await run('return read_setting("key")')).result).toMatchObject({ value: 'edited' });
  });
}, 60_000);

test('an unreadable file with a long escaped title produces a reply and a transcript row', async () => {
  await scenario('script-long-title', async fixture => {
    const id = await save(fixture, 'A' + '\u{e0061}'.repeat(119), settingsLibrary);
    await writeFile(join(fixture.dirs.workspace, 'preambles', id, 'data.json'), '{}');
    const chatId = fixture.newChatId();
    const { result } = await scripts(fixture, chatId)('return read_setting("key")', [id + ':reader']);
    expect(result).toMatchObject({ status: 'error', error: { code: 'PREAMBLE_DATA_UNAVAILABLE' } });
    const { messages } = await fixture.client.getMessages(chatId);
    expect(messages.some(({ message }) => message.type === 'tool-result'
      && parseGarconScriptResultContent(message.content)?.status === 'error')).toBeTrue();
  });
}, 60_000);

test('an unreadable or over-budget snapshot only stops the affected preamble data call', async () => {
  await scenario('script-data-unavailable', async fixture => {
    const ids: string[] = [];
    for (const name of ['alpha', 'beta', 'gamma']) {
      const source = 'def read_' + name + '():\n    return get_preamble_data("x", default="none")\n'
        + 'preamble(name="' + name + '", groups={"default":{"exports":[read_' + name + ']}})';
      const id = await save(fixture, name, source);
      ids.push(id);
      if (name === 'gamma') continue;
      for (const [key, size] of [['a', 32766], ['b', 32755]] as const) {
        await fixture.client.put(catalog + '/data', {
          id, key, expected: null, value: { type: 'text', text: 's'.repeat(size) },
        });
      }
    }
    const run = scripts(fixture, fixture.newChatId());
    expect((await run('return 42', ids)).result).toMatchObject({ value: 42 });
    expect((await run('return read_gamma()')).result).toMatchObject({
      status: 'error', error: { code: 'PREAMBLE_DATA_LIMIT', message: expect.stringContaining('gamma') },
    });
    await writeFile(join(fixture.dirs.workspace, 'preambles', ids[0]!, 'data.json'), '{"version":99}');
    expect((await run('return read_beta()')).result).toMatchObject({ value: 'none' });
    expect((await run('return read_alpha()')).result).toMatchObject({
      status: 'error', error: { message: expect.stringContaining('alpha') },
    });
  });
}, 90_000);

const prepareSharedWrites = prepareScriptWorkspace({ manage_chats: 'ask', preamble_data: 'ask' }, 'all-executors');

for (const kind of ['read', 'write'] as const) {
  test(`a preamble edit while appending a row preserves a completed ${kind}`, async () => {
    await withIntegrationFixture('script-replay-' + kind, async fixture => {
      const { recipient } = await announcementTarget(fixture);
      const id = await save(fixture, 'Shared settings', settingsLibrary);
      const chatId = fixture.newChatId();
      await fixture.client.put(catalog + '/data', {
        id, key: 'key', expected: null, value: { type: 'text', text: 'stored' },
      });
      const write = kind === 'write';
      const source = [
        write ? 'answer = change_setting("key", "saved")' : 'answer = read_setting("key")',
        `add_chat_row(chat_id="${recipient}", body=answer)`,
        'return answer',
      ].join('\n');
      const { result } = await scripts(fixture, chatId)(source, [write ? id : id + ':reader'], async () => {
        if (write) await workflowDecision(fixture.client, chatId)();
        await workflowDecision(fixture.client, chatId, async card => {
          expect(card.operation.summary).toBe('Append a display-only transcript row');
          await save(fixture, 'Shared settings', settingsLibrary.replaceAll('"missing"', '"edited"')
            .replace('return get_preamble_data(key)', 'return "edited"'), id);
        })();
      });
      expect(result).toMatchObject({ status: 'ok', value: write ? 'saved' : 'stored' });
      const rows = (await fixture.client.getMessages(recipient)).messages.filter(item => item.message.type === 'cli-row');
      expect(rows).toHaveLength(1);
    }, { prepareControllerWorkspace: prepareSharedWrites });
  }, 60_000);
}

test('the preamble title is current when asking and must still match when writing', async () => {
  await withIntegrationFixture('script-data-title', async fixture => {
    const { recipient } = await announcementTarget(fixture);
    const id = await save(fixture, 'First title', settingsLibrary);
    const chatId = fixture.newChatId();
    const source = `add_chat_row(chat_id="${recipient}", body="Example")\nreturn change_setting("key", "value")`;
    const { result } = await scripts(fixture, chatId)(source, [id], async () => {
      await workflowDecision(fixture.client, chatId, async () => {
        await save(fixture, 'Second title', settingsLibrary, id);
      })();
      await workflowDecision(fixture.client, chatId, async card => {
        expect(card.operation.summary).toContain('Second title');
        await save(fixture, 'Third title', settingsLibrary, id);
      })();
    });
    expect(result).toMatchObject({ status: 'error', error: { code: 'PREAMBLE_DATA_CHANGED' } });
    expect(await fixture.client.post(catalog + '/data', { id })).toMatchObject({ entries: [] });
  }, { prepareControllerWorkspace: prepareSharedWrites });
}, 60_000);

test('unreadable data before a write approval is reported as unavailable', async () => {
  await withIntegrationFixture('script-data-unreadable', async fixture => {
    const { recipient } = await announcementTarget(fixture);
    const id = await save(fixture, 'Shared settings', settingsLibrary);
    const chatId = fixture.newChatId();
    const source = `add_chat_row(chat_id="${recipient}", body="Example")\nreturn change_setting("key", "value")`;
    const { result } = await scripts(fixture, chatId)(source, [id], workflowDecision(fixture.client, chatId, async () => {
      await writeFile(join(fixture.dirs.workspace, 'preambles', id, 'data.json'), '{"version":99}');
    }));
    expect(result).toMatchObject({ status: 'error', error: { code: 'PREAMBLE_DATA_UNAVAILABLE' } });
  }, { prepareControllerWorkspace: prepareSharedWrites });
}, 60_000);

test('a child started with task:report uses its own block to report', async () => {
  await withIntegrationFixture('script-task-report', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'task report');
    const prompt = 'Inspect the proposed interface.';
    const childRequest = openAi.holdNext({ matchesLastUserText: text => text.endsWith(prompt) });
    const started = await run([
      `return start_child_chat(${JSON.stringify(prompt)}, preambles=["task:report"],`,
      'script_permissions={"reply_parent":"allow"}, ref="interface-review")',
    ].join('\n'));
    expect(started).toMatchObject({ status: 'ok' });
    const childId = (started.value as { chat_id: string }).chat_id;
    expect(started.value).not.toHaveProperty('turn_id');
    const request = await withTimeout(childRequest.received, 15_000, () => 'Missing report-group child');
    expect(request.lastUserText).toContain('<garcon-script>\nreply_parent(r"""Your result.""")\nreturn\n</garcon-script>');
    expect(request.lastUserText).toContain('No other calls.');

    const reply = openAi.holdNext({
      matchesLastUserText: text => text.startsWith(`<garcon-message from="${childId}">`),
    });
    const childCursor = client.markEvents();
    expect(childRequest.releaseText(
      '<garcon-script>\nreply_parent(r"""Interface looks fine.""")\nreturn\n</garcon-script>',
    )).toBe(true);
    expect((await client.waitForTurnTerminal(childId, undefined, { afterIndex: childCursor })).type)
      .toBe('agent-run-finished');
    const delivered = await withTimeout(reply.received, 15_000, () => 'Missing task report');
    expect(delivered.lastUserText).toBe(`<garcon-message from="${childId}">\nInterface looks fine.\n</garcon-message>`);
    const parentCursor = client.markEvents();
    expect(reply.releaseText('Interface report acknowledged.')).toBe(true);
    expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: parentCursor })).type)
      .toBe('agent-run-finished');
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);

test('installed Amp specialists report, expose bounded previews and delete with inherited and stored settings', async () => {
  await withIntegrationFixture('script-amp', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const snapshot = await client.get<PreamblesSnapshot>(catalog);
    const amp = snapshot.preambles.find(entry => entry.title === 'garcon-amp');
    if (!amp) throw new Error('Missing built-in Amp preamble');
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'amp', [amp.id]);
    for (const number of [1, 2]) {
      if (number === 2) {
        const save = 'amp_save("profile:medium", {"finder":["inherit","inherit"]})\nreturn amp_configure(profile="medium")';
        const saved = await run(save, workflowDecision(client, parent));
        expect(saved).toMatchObject({ status: 'ok', value: { finder: [{}, {}], oracle: [{ model: 'opus' }] } });
      }
      const prompt = 'Synthetic search ' + number;
      const children = Array.from({ length: number }, () => openAi.holdNext({ matchesLastUserText: text => text.endsWith(prompt) }));
      const launch = await run('return finder("' + prompt + '")');
      expect(launch.status).toBe('ok');
      const receipts = launch.value as Array<{ chat_id: string }>;
      expect(receipts).toHaveLength(number);
      for (const receipt of receipts) expect(receipt).not.toHaveProperty('turn_id');
      const ref = 'amp-finder-' + number;
      const answer = 'Synthetic match '.repeat(300) + 'END';
      const childrenCursor = client.markEvents();
      for (const [index, child] of children.entries()) {
        const request = await withTimeout(child.received, 15_000, () => 'Missing Finder request');
        expect(request.lastUserText).toContain('# Finder');
        const block = request.lastUserText.match(/^<garcon-script>\n[\s\S]*?\n<\/garcon-script>$/mu)?.[0];
        if (!block) throw new Error('Missing Finder report block');
        const body = `Synthetic report ${number}-${index}`;
        const report = openAi.holdNext({
          matchesLastUserText: text => text.startsWith('<garcon-message') && text.includes(body),
        });
        expect(child.releaseText(`${answer}\n${block.replace('<summary>', body)}`)).toBe(true);
        const delivered = await withTimeout(report.received, 15_000, () => 'Missing Finder report');
        expect(delivered.lastUserText).toContain(`${ref}\n\n${body}`);
        const parentCursor = client.markEvents();
        expect(report.releaseText('Report noted.')).toBe(true);
        await client.waitForTurnTerminal(parent, undefined, { afterIndex: parentCursor });
      }
      for (const receipt of receipts) {
        expect((await client.waitForTurnTerminal(receipt.chat_id, undefined, { afterIndex: childrenCursor })).type)
          .toBe('agent-run-finished');
      }
      const collected = await run(`return amp_collect("${ref}")`);
      expect(collected).toMatchObject({
        status: 'ok',
        value: {
          children: receipts.map(receipt => ({
            ref, chat_id: receipt.chat_id, phase: 'idle', last: answer.slice(0, 200),
          })),
        },
      });
      expect((await run('amp_delete("' + ref + '")\nreturn True')).status).toBe('ok');
      const { sessions } = await client.listChats();
      for (const receipt of receipts) expect(sessions.some(chat => chat.id === receipt.chat_id)).toBe(false);
    }
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ preamble_data: 'ask', delete_child_chat: 'allow', read_chats: 'allow' }) });
}, 90_000);
