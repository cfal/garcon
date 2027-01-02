import { expect, test } from 'bun:test';
import { mkdir, readFile, rmdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withTimeout } from '../../support/deferred.js';
import {
  acceptedEffectTurnId, directScriptRunner, prepareScriptWorkspace, setExecutorScriptRules, workflowDecision,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

async function tryInChild(fixture: IntegrationFixture, parent: string,
  run: ReturnType<typeof directScriptRunner>, source: string, expected: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  const child = openAi.holdNext({ matchesLastUserText: text => text.endsWith('show the heading here.') });
  const started = await run(source);
  expect(started.status).toBe('ok');
  const { chat_id } = started.value as { chat_id: string };
  expect(started.value).not.toHaveProperty('turn_id');
  const turnId = acceptedEffectTurnId(started);
  const request = await withTimeout(child.received, 15_000, () => 'Missing child request');
  expect(request.lastUserText).toContain('review_label(topic)');
  const prefix = `<garcon-message from="${chat_id}">\n`;
  const reply = openAi.holdNext({ matchesLastUserText: text => text.startsWith(prefix) });
  expect(child.releaseText('<garcon-script>\nreply_parent(review_label("login"))\nreturn\n</garcon-script>')).toBeTrue();
  expect((await client.waitForTurnTerminal(chat_id, turnId)).type).toBe('agent-run-finished');
  const message = await withTimeout(reply.received, 15_000, () => 'Missing child reply');
  expect(message.lastUserText).toBe(prefix + expected + '\n</garcon-message>');
  const afterIndex = client.markEvents();
  expect(reply.releaseText('Checked the heading.')).toBeTrue();
  await client.waitForTurnTerminal(parent, undefined, { afterIndex });
  return chat_id;
}

test('the installed snippets guide creates, tests and updates a child chat function', async () => {
  await withIntegrationFixture('snippets-guide', async fixture => {
    const { client } = fixture;
    const { preambles } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const guide = preambles.find(entry => entry.snippetShortName === 'snippets');
    if (!guide?.script) throw new Error('Missing snippets guide');
    const blocks = Array.from(guide.script.matchAll(/~~~python\n([\s\S]*?)\n~~~/gu), match => match[1]);
    expect(blocks).toHaveLength(4);
    const [attempt, create, start, update] = blocks;
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'snippet guide', [guide.id]);
    expect(await run(attempt)).toMatchObject({ status: 'ok', value: 'Review login' });
    const created = await run(create, workflowDecision(client, parent, approval => {
      expect(approval.allowsSession).toBe(false);
      expect(approval.operation.summary).toContain('Review label');
      expect(approval.operation.snippet).toMatchObject({
        kind: 'script', title: 'Review label', alias: 'review_labeler', previousSource: null, automatic: 'off',
      });
    }));
    expect(created.status).toBe('ok');
    const { id, revision } = created.value as { id: string; revision: string };
    const withId = (block: string) => block.replace('11111111-1111-4111-8111-111111111111', id);
    const childId = await tryInChild(fixture, parent, run, withId(start), 'Review login');
    const updated = await run(withId(update), workflowDecision(client, parent, async approval => {
      expect(approval.operation.snippet).toMatchObject({
        previousSource: expect.stringContaining('return "Review "'),
        source: expect.stringContaining('return "Review: "'), chats: 1,
      });
      await client.put('/api/v1/chats/archive', { chatId: childId, isArchived: true });
    }));
    expect(updated).toMatchObject({ status: 'ok', value: { id } });
    const next = (updated.value as { revision: string }).revision;
    expect(typeof next).toBe('string');
    expect(next).not.toBe(revision);
    expect(await run([
      'entry = get_snippet("review_labeler")',
      `return update_snippet(entry["id"], entry["content"], expected_revision="${revision}")`,
    ].join('\n'))).toMatchObject({
      status: 'error', error: { code: 'SNIPPET_REFUSED', message: expect.stringContaining('changed') },
    });
    await tryInChild(fixture, parent, run, withId(start), 'Review: login');
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ snippets: 'ask' }) });
}, 90_000);

test('snippet reads and saves follow Allow, Deny and Ask across rule changes', async () => {
  await withIntegrationFixture('snippet-permissions', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'snippet access');
    const result = await run([
      'list_preambles(limit=1)',
      'saved = create_text_snippet("Review", "Read {{arguments}}", alias="read_notes", default_arguments="notes")',
      'entry = get_snippet("read_notes")',
      'update_snippet(saved["id"], "Check {{arguments}}", expected_revision=entry["revision"])',
      'return get_snippet(saved["id"])',
    ].join('\n'));
    expect(result).toMatchObject({
      status: 'ok', value: {
        kind: 'text', title: 'Review', alias: 'read_notes', content: 'Check {{arguments}}',
        default_arguments: 'notes', groups: {}, automatic: false, error: null,
      },
    });
    const { revision } = result.value as { revision: string };
    await setExecutorScriptRules(fixture, { snippets: 'deny' });
    const before = await fixture.client.get<PreamblesSnapshot>(catalog);
    for (const source of [
      'get_snippet("snippets")',
      'create_text_snippet("Notes", "Review")',
      'create_script_snippet("def broken(")',
      `update_snippet("read_notes", "Changed", expected_revision="${revision}")`,
    ]) {
      expect(await run(`return ${source}`)).toMatchObject({
        status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [],
      });
    }
    expect(await fixture.client.get<PreamblesSnapshot>(catalog)).toEqual(before);
    expect(await run('return check_script("def broken(")')).toMatchObject({
      status: 'ok', value: { ok: false, error: expect.any(String) },
    });
    await setExecutorScriptRules(fixture, { snippets: 'ask' });
    await checkRefusalsAndConcurrentEdit(fixture);
    await checkAutomaticEdit(fixture);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ snippets: 'allow' }) });
}, 90_000);

const catalog = '/api/v1/preambles';
const note = { title: 'Notes', snippetShortName: 'notes', enabled: false, scope: { type: 'global' }, content: 'Before' };

async function addSnippet({ client }: IntegrationFixture, preamble: typeof note & { script?: string; defaultArguments?: string }) {
  const { revision } = await client.get<PreamblesSnapshot>(catalog);
  const { snapshot } = await client.post<{ snapshot: PreamblesSnapshot }>(catalog, { expectedRevision: revision, preamble });
  return snapshot.preambles.find(p => p.snippetShortName === preamble.snippetShortName)!.id;
}

const replace = (content: string) =>
  'return update_snippet("notes", ' + JSON.stringify(content) + ', expected_revision=get_snippet("notes")["revision"])';

test('only an independent chat can remove a selected group and usage is informational', async () => {
  await withIntegrationFixture('snippet-group', async fixture => {
    const { client } = fixture;
    const source = 'preamble(name="Notes", groups={"default":{"guidance":"Notes"}})';
    const id = await addSnippet(fixture, { ...note, content: '', script: source.replace('}})', '},"member":{"guidance":"Team"}})') });
    const selected = fixture.newChatId();
    const run = directScriptRunner(fixture, selected, 'group', [id + ':member']);
    expect(await run(replace(source))).toMatchObject({ error: { message: expect.stringContaining('another chat') } });
    const schedule = {
      schedule: { type: 'once' as const, runAtUtc: new Date(Math.ceil(Date.now() / 60000 + 60) * 60000).toISOString() },
      target: { type: 'existing-chat' as const, chatId: selected, busyBehavior: 'skip' as const },
      prompt: 'Read notes',
    };
    const first = await client.createScheduledPrompt({ expectedRevision: 0, scheduledPrompt: schedule });
    const agent = fixture.directAgents.openAi;
    const chosen = await client.createScheduledPrompt({
      expectedRevision: first.snapshot.revision,
      scheduledPrompt: { ...schedule, target: {
        type: 'new-chat', executorId: client.executorId, agentId: agent.agentId,
        projectPath: fixture.executionDirs.project, model: agent.provider.model, apiProviderId: agent.provider.providerId,
        modelEndpointId: agent.provider.endpointId, modelProtocol: agent.provider.protocol, tags: [],
        permissionMode: 'default', thinkingMode: 'none', agentSettingsById: { [agent.agentId]: agent.agentSettings },
        preambleChoice: { mode: 'explicit', orderedPreambleIds: [id] },
      } },
    });
    const second = await client.createScheduledPrompt({ expectedRevision: chosen.snapshot.revision, scheduledPrompt: schedule });
    await client.put('/api/v1/scheduled-prompts/enabled', {
      id: second.scheduledPrompt.id, expectedRevision: second.snapshot.revision, enabled: false,
    });
    const other = fixture.newChatId();
    const change = directScriptRunner(fixture, other, 'independent');
    const inspect = (chats: number, decision: 'deny' | 'allow-once') => workflowDecision(client, other, approval => {
      expect(approval.operation.snippet).toMatchObject({ source, removedGroups: ['member'], chats, schedules: 2 });
    }, decision);
    expect(await change(replace(source), inspect(1, 'deny'))).toMatchObject({ error: { code: 'USER_DENIED' } });
    await client.put('/api/v1/chats/archive', { chatId: selected, isArchived: true });
    expect(await change(replace(source), inspect(0, 'allow-once'))).toMatchObject({ status: 'ok', value: { id } });
    const saved = await client.get<PreamblesSnapshot>(catalog);
    expect(saved.preambles.find(entry => entry.id === id)?.script).toBe(source);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ snippets: 'ask' }) });
}, 60_000);

async function checkRefusalsAndConcurrentEdit(fixture: IntegrationFixture) {
  const { client } = fixture;
  const chatId = fixture.newChatId();
  const run = directScriptRunner(fixture, chatId, 'edit');
  expect(await run([
    'guide = get_snippet("snippets")',
    'return update_snippet(guide["id"], guide["content"], expected_revision=guide["revision"])',
  ].join('\n'))).toMatchObject({
    status: 'error', error: { code: 'SNIPPET_REFUSED', message: expect.stringContaining('Make a copy') },
  });
  const id = await addSnippet(fixture, note);
  await addSnippet(fixture, { ...note, snippetShortName: 'large', defaultArguments: 'x'.repeat(32000) });
  for (const [source, reason] of [
    ['return get_snippet("absent")', 'No snippet is called "absent"'],
    ['return create_text_snippet("Review", "x" * 31999 + "😀")', '32,000'],
    ['return create_text_snippet("Review", "Read", default_arguments="x" * 31999 + "😀")', '32,000'],
    ['return create_text_snippet("Review", "x", alias="Bad alias")', '64'],
    [replace('Before'), 'Nothing changed.'],
    ['return update_snippet("large", "界" * 12000, expected_revision=get_snippet("large")["revision"])', 'browser'],
    ['return get_snippet("5bdf6aa6-6abe-4e97-8e40-be733a45c340")', 'generated'],
    ['return update_snippet("5bdf6aa6-6abe-4e97-8e40-be733a45c340", "New", expected_revision="any")', 'generated'],
  ]) {
    expect(await run(source)).toMatchObject({ error: { message: expect.stringContaining(reason) } });
  }
  expect(await run('return create_script_snippet("def broken(")')).toMatchObject({
    status: 'error', error: { code: 'SNIPPET_REFUSED' },
  });
  const result = await run(replace('After'), workflowDecision(client, chatId, async () => {
    const { revision } = await client.get<PreamblesSnapshot>(catalog);
    await client.put(catalog, { expectedRevision: revision, id, preamble: { ...note, content: 'Browser' } });
  }));
  expect(result).toMatchObject({
    status: 'error', error: { code: 'SNIPPET_REFUSED', message: expect.stringContaining('changed') },
    effects: [{ operation: 'update_snippet', status: 'rejected' }],
  });
  const folder = join(fixture.dirs.workspace, 'preambles', id);
  const pending = join(folder, 'content.txt.new');
  const failed = await run(replace('Retry'), workflowDecision(client, chatId, async approval => {
    expect(approval.operation.snippet).toMatchObject({ previousSource: 'Browser', source: 'Retry' });
    await mkdir(pending);
  }));
  expect(failed).toMatchObject({
    status: 'error', error: { code: 'SNIPPET_REFUSED' },
    effects: [{ operation: 'update_snippet', status: 'rejected' }],
  });
  await rmdir(pending);
  expect(await readFile(join(folder, 'content.txt'), 'utf8')).toBe('Browser');
  expect(await run('return get_snippet("notes")["content"]')).toMatchObject({ value: 'Browser' });
}

async function checkAutomaticEdit(fixture: IntegrationFixture) {
  const { client } = fixture;
  const chatId = fixture.newChatId();
  const run = directScriptRunner(fixture, chatId, 'automatic snippet');
  const { revision } = await client.get<PreamblesSnapshot>(catalog);
  const definition = {
    ...note, snippetShortName: 'filtered', enabled: true, defaultArguments: 'the diff',
    scope: {
      type: 'project-paths',
      rules: [{ executorId: client.executorId, projectPath: fixture.executionDirs.project, includeNested: true }],
    },
    tagFilter: { mode: 'any', tags: ['review'] },
  };
  await client.post(catalog, { expectedRevision: revision, preamble: definition });
  const read = async () => (await client.get<PreamblesSnapshot>(catalog)).preambles
    .find(entry => entry.snippetShortName === 'filtered')!;
  const before = await read();
  const content = 'x'.repeat(31998) + '😀';
  const result = await run([
    'entry = get_snippet("filtered")',
    'return update_snippet(entry["id"], "x" * 31998 + "😀", expected_revision=entry["revision"])',
  ].join('\n'), workflowDecision(client, chatId, async approval => {
    expect(approval.allowsSession).toBe(false);
    expect(approval.operation.snippet).toMatchObject({
      automatic: 'selected-projects', filtered: true, previousSource: 'Before', source: content,
    });
    expect(await read()).toEqual(before);
  }));
  expect(result).toMatchObject({ status: 'ok', value: { id: before.id } });
  expect(await read()).toEqual({ ...before, content, updatedAt: expect.any(String) });
}
