import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ChatScriptPolicySnapshot, ScriptRules } from '../../../contract/script-permissions.js';
import { acceptedEffectTurnId, directScriptRunner, prepareScriptWorkspace, scriptKeywords, setExecutorScriptRules, waitForApproval } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

type RunScript = (source: string, pending?: () => Promise<void>) => Promise<unknown>;

function withChatScripts(
  name: string,
  scriptDefaults: ScriptRules,
  exercise: (fixture: IntegrationFixture, chatId: string, recipient: string, run: RunScript) => Promise<void>,
) {
  return withIntegrationFixture(name, async fixture => {
    const { client, directAgents, executionDirs, fakeProviders } = fixture;
    const chatId = fixture.newChatId();
    const recipient = fixture.newChatId();
    const projectPath = executionDirs.project;
    const seed = await client.startDirectChat({
      chatId: recipient, content: 'Synthetic recipient', projectPath, agent: directAgents.openAiResponses,
    });
    expect((await client.waitForTurnTerminal(recipient, seed.turnId)).type).toBe('agent-run-finished');
    const run = directScriptRunner(fixture, chatId, 'chat operation');
    await exercise(fixture, chatId, recipient, run);
    expect(fakeProviders.openAiResponses.requests().map(request => request.lastUserText)).toEqual(['Synthetic recipient']);
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace(scriptDefaults, 'all-executors'),
  });
}

function accepted(operation: string) {
  return { kind: 'workspace', operation, callIndex: 0, status: 'accepted' };
}

test('Python add_row persists the full large body without a grant', async () => {
  await withChatScripts('script-large-row', {}, async ({ client }, chatId, _, run) => {
    const body = 'q'.repeat(13_000);
    const result = await run('return add_row(body="q" * 13000)');
    const appended = (await client.getMessages(chatId)).messages.filter(entry => entry.message.type === 'cli-row');
    expect(appended).toHaveLength(1);
    expect(appended[0]!.message).toMatchObject({ content: body });
    expect(result).toMatchObject({
      status: 'ok', effects: [accepted('add_row')],
      value: { chat_id: chatId, ordinal: appended[0]!.ordinal, duplicate: false },
    });
  });
}, 90_000);

test('Python self rows do not grant permission to append to another chat', async () => {
  await withChatScripts('script-row-denial', { manage_chats: 'deny' }, async ({ client }, chatId, recipient, run) => {
    const before = await client.getMessages(recipient);
    const result = await run('return add_row("Synthetic self notice")');
    const own = await client.getMessages(chatId);
    const rows = own.messages.filter(entry => entry.message.type === 'cli-row');
    expect(rows).toHaveLength(1);
    expect(rows[0]!.message).toMatchObject({
      content: 'Synthetic self notice', presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
    });
    expect(result).toMatchObject({
      status: 'ok', effects: [accepted('add_row')],
      value: { chat_id: chatId, transcript_view_id: own.transcriptViewId, ordinal: rows[0]!.ordinal, duplicate: false },
    });
    expect(await run(`return add_chat_row(chat_id="${recipient}", body="Denied")`)).toMatchObject({
      status: 'error', error: { function: 'add_chat_row', code: 'PERMISSION_DENIED', phase: 'host' }, effects: [],
    });
    expect((await client.getMessages(recipient)).messages).toEqual(before.messages);
  });
}, 90_000);

test('Python presentation rows deduplicate across turns without starting recipient work', async () => {
  await withChatScripts('script-row-retry', { manage_chats: 'allow', read_chats: 'allow' }, async ({ client, directAgents }, _, recipient, run) => {
    const before = await client.getMessages(recipient);
    const source = `return add_chat_row(chat_id="${recipient}", body="**Synthetic**", title=" Report ", color="ABCDEF,#123456", markdown=True, collapsible=True, idempotency_key="report-1")`;
    const first = await run(source);
    const retry = await run(source);
    expect(await run(source.replace('**Synthetic**', 'Changed'))).toMatchObject({
      status: 'error', error: { code: 'IDEMPOTENCY_CONFLICT', phase: 'host', callIndex: 0 },
      effects: [{ ...accepted('add_chat_row'), status: 'rejected' }],
    });
    expect(await run(`return chat_status(chat_id="${recipient}")`)).toMatchObject({
      status: 'ok', effects: [],
      value: {
        chat_id: recipient, executor_id: client.executorId, agent_id: directAgents.openAiResponses.agentId,
        phase: 'idle', queue_count: 0, queue_paused: false, pending_requests: [],
      },
    });
    const after = await client.getMessages(recipient);
    expect(after.messages).toHaveLength(before.messages.length + 1);
    const row = after.messages.at(-1)!;
    expect(row.message).toMatchObject({
      type: 'cli-row', content: '**Synthetic**', title: 'Report', format: 'markdown', disclosure: 'collapsed',
      presentation: { style: 'custom', customStyle: { lightAccent: '#abcdef', darkAccent: '#123456' } },
    });
    const receipt = { chat_id: recipient, transcript_view_id: before.transcriptViewId, ordinal: row.ordinal };
    expect(first).toMatchObject({ status: 'ok', value: { ...receipt, duplicate: false }, effects: [accepted('add_chat_row')] });
    expect(retry).toMatchObject({ status: 'ok', value: { ...receipt, duplicate: true }, effects: [accepted('add_chat_row')] });
  });
}, 90_000);

test('list_models lets a script continue past an unavailable catalog but rejects unknown agents', async () => {
  await withIntegrationFixture('script-model-unavailable', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'catalog');
    const agent = JSON.stringify(fixture.directAgents.openAi.agentId);
    expect(await run(`return [list_models("fx"), list_models(${agent})["items"][0]["model"]]`)).toMatchObject({
      status: 'ok',
      value: [
        { executor_id: fixture.client.executorId, items: [], total: 0, unavailable: 'The agent model catalog could not be read.' },
        expect.any(String),
      ],
    });
    expect(await run('return list_models("unknown-agent")')).toMatchObject({ status: 'error' });
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace(),
    resolveServerEnvironment: dirs => ({ GARCON_FX_BINARY: join(dirs.home, 'missing-fx') }),
  });
}, 90_000);

test('list_child_chats shows own child metadata without read_chats', async () => {
  await withIntegrationFixture('script-child-metadata', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'child metadata');
    const child = await run('return start_child_chat("Synthetic child", tags=["child"])') as { value: { chat_id: string } };
    expect(child.value).not.toHaveProperty('turn_id');
    await fixture.client.waitForTurnTerminal(child.value.chat_id, acceptedEffectTurnId(child));
    expect(await run('return list_chats()')).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' } });
    expect(await run('return list_child_chats()')).toMatchObject({
      status: 'ok', value: { total: 1, items: [{
        chat_id: child.value.chat_id, project_path: fixture.executionDirs.project, tags: ['child'],
        provider_id: fixture.directAgents.openAi.provider.providerId, phase: 'idle',
      }] },
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'allow', read_chats: 'deny' }) });
}, 90_000);

test('Python status and catalogs resolve the emitting executor and configured model', async () => {
  await withChatScripts('script-chat-catalog', { read_chats: 'allow' }, async ({ client, directAgents }, chatId, _, run) => {
    const { agentId, provider } = directAgents.openAi;
    const executorId = client.executorId;
    const options = { agent_id: agentId, provider_id: provider.providerId, endpoint_id: provider.endpointId, limit: 1, offset: 0 };
    const explicitOptions = { ...options, executor_id: executorId };
    expect(await run('return list_agents(limit=100)["items"]')).toMatchObject({
      status: 'ok', value: expect.arrayContaining([expect.objectContaining({ agent_id: agentId, default_model: provider.model })]),
    });
    const agentItem = {
      agent_id: expect.any(String), label: expect.any(String), permission_modes: expect.any(Array),
      reasoning_efforts: expect.any(Array), default_model: expect.any(String),
      supports_steering: expect.any(Boolean), supports_fork: expect.any(Boolean),
    };
    expect(await run([
      'current = chat_status()',
      'first = list_agents(limit=1)',
      'explicit = list_agents(limit=1, executor_id="' + executorId + '")',
      'rest = list_agents(offset=first["next_offset"], limit=100)',
      `models = list_models(${scriptKeywords(options)})`,
      `explicit_models = list_models(${scriptKeywords(explicitOptions)})`,
      'return {"current": current, "first": first, "explicit": explicit, "rest": rest, "models": models, "explicit_models": explicit_models}',
    ].join('\n'))).toMatchObject({
      status: 'ok', effects: [],
      value: {
        current: { chat_id: chatId, executor_id: executorId, agent_id: agentId },
        first: { executor_id: executorId, next_offset: 1, items: [agentItem], total: expect.any(Number) },
        explicit: { executor_id: executorId, next_offset: 1, items: [agentItem], total: expect.any(Number) },
        rest: { executor_id: executorId, items: expect.arrayContaining([expect.objectContaining(agentItem)]) },
        models: { executor_id: executorId, items: [{ model: provider.model, label: expect.any(String), provider_id: provider.providerId, provider_name: expect.any(String), endpoint_id: provider.endpointId }] },
        explicit_models: { executor_id: executorId, items: [{ model: provider.model, provider_name: expect.any(String) }] },
      },
    });
    const pages = await run(`return [list_agents(limit=2), list_models(${JSON.stringify(agentId)}, limit=1)]`) as { value: Array<Record<string, unknown>> };
    for (const page of pages.value) {
      expect(typeof page.total).toBe('number');
      for (const absent of ['page', 'has_more', 'offset', 'limit']) expect(page).not.toHaveProperty(absent);
      const total = page.total as number;
      const count = (page.items as unknown[]).length;
      expect(total).toBeGreaterThan(count);
      expect(page.next_offset).toBe(count);
    }
  });
}, 90_000);

test('Python metadata changes are visible in the chat list and reversible', async () => {
  await withChatScripts('script-chat-metadata', { manage_chats: 'allow', archive_chat: 'allow' }, async ({ client }, _, recipient, run) => {
    async function change(operation: string, options: Record<string, string | string[]>, expected: Record<string, unknown>) {
      const source = `return ${operation}(${scriptKeywords({ chat_id: recipient, ...options })})`;
      expect(await run(source)).toMatchObject({
        status: 'ok', value: { chat_id: recipient }, effects: [accepted(operation)],
      });
      expect((await client.listChats()).sessions.find(chat => chat.id === recipient)).toMatchObject(expected);
    }
    await change('rename_chat', { title: 'Synthetic report' }, { title: 'Synthetic report' });
    await change('set_chat_tags', { tags: ['alpha', 'beta'] }, { tags: ['alpha', 'beta'] });
    await change('pin_chat', {}, { isPinned: true });
    await change('unpin_chat', {}, { isPinned: false });
    await change('archive_chat', {}, { isArchived: true });
    expect(await run(`return pin_chat(chat_id="${recipient}")`)).toMatchObject({
      status: 'error', error: { code: 'CHAT_METADATA_REFUSED' },
    });
    expect((await client.listChats()).sessions.find(chat => chat.id === recipient)).toMatchObject({ isArchived: true });
    await change('unarchive_chat', {}, { isArchived: false });
    await change('set_chat_tags', { tags: [] }, { tags: [], title: 'Synthetic report' });
  });
}, 120_000);

test('pin approval cannot restore a chat archived while approval was pending', async () => {
  await withChatScripts('script-pin-archive', { manage_chats: 'ask' }, async ({ client }, chatId, recipient, run) => {
    const result = await run(`return pin_chat(chat_id="${recipient}")`, async () => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      await client.put('/api/v1/chats/archive', { chatId: recipient, isArchived: true });
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    });
    expect(result).toMatchObject({ status: 'error', error: { code: 'CHAT_METADATA_REFUSED' } });
    expect((await client.listChats()).sessions.find(chat => chat.id === recipient)).toMatchObject({ isArchived: true });
  });
}, 90_000);

interface ListedItem {
  chat_id: string;
  ref?: string;
  parent_chat_id?: string;
  project_path: string;
  model?: string;
  archived: boolean;
  title: string;
}

test('Python chat lookups expose catalog fields, previews, scope and native session matches', async () => {
  await withChatScripts('script-chat-lookups', { run_child_chats: 'allow', read_chats: 'allow', archive_chat: 'allow' }, async (fixture, chatId, recipient, run) => {
    const { client, directAgents, executionDirs } = fixture;
    const executorId = client.executorId;
    const agentId = directAgents.openAi.agentId;

    const previewChat = fixture.newChatId();
    const first = await client.startDirectChat({
      chatId: previewChat, content: 'Initial preview topic', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    expect((await client.waitForTurnTerminal(previewChat, first.turnId)).type).toBe('agent-run-finished');
    const second = await client.runDirectChat({
      chatId: previewChat, content: 'zebraquarkword in follow-up', agent: directAgents.openAi,
    });
    expect((await client.waitForTurnTerminal(previewChat, second.turnId)).type).toBe('agent-run-finished');

    let previewItem: ListedItem | undefined;
    for (let attempt = 0; attempt < 60 && !previewItem; attempt++) {
      const listed = await run('return list_chats(filter="zebraquarkword", limit=20)');
      expect(listed).toMatchObject({ status: 'ok', effects: [] });
      previewItem = ((listed as { value: { items: ListedItem[] } }).value.items).find(item => item.chat_id === previewChat);
      if (!previewItem) await Bun.sleep(50);
    }
    expect(previewItem).toBeDefined();
    expect(previewItem!.title).not.toContain('zebraquarkword');

    const listed = await run(`return list_chats(filter="id:${recipient}", limit=10)`) as { value: { items: Array<ListedItem & { phase: string }>; total: number; next_offset?: number } };
    expect(listed.value.total).toBe(1);
    expect(listed.value.next_offset).toBeUndefined();
    for (const absent of ['page', 'has_more', 'offset', 'limit']) expect(listed.value).not.toHaveProperty(absent);
    const recipientItem = listed.value.items[0]!;
    expect(recipientItem).toMatchObject({
      chat_id: recipient, executor_id: executorId, project_path: executionDirs.project,
      agent_id: directAgents.openAiResponses.agentId, archived: false, phase: 'idle',
    });
    expect('processing_phase' in recipientItem).toBe(false);
    expect(typeof recipientItem.model).toBe('string');
    for (const flag of ['pinned', 'unread', 'archived']) expect(typeof (recipientItem as unknown as Record<string, unknown>)[flag]).toBe('boolean');
    expect(Array.isArray((recipientItem as unknown as Record<string, unknown>).tags)).toBe(true);
    expect('parent_chat_id' in recipientItem).toBe(false);
    expect('ref' in recipientItem).toBe(false);
    expect('turn_id' in recipientItem).toBe(false);

    const started = await run('return start_child_chat("Synthetic child task", ref="lookup-child")') as {
      status: string; value: { chat_id: string };
    };
    expect(started.status).toBe('ok');
    expect(started.value).not.toHaveProperty('turn_id');
    const childId = started.value.chat_id;
    const turnId = acceptedEffectTurnId(started);
    expect(typeof turnId).toBe('string');
    expect((await client.waitForTurnTerminal(childId, turnId)).type).toBe('agent-run-finished');
    const childrenBefore = await run('return list_child_chats(limit=50)') as { value: { items: ListedItem[] } };
    expect(childrenBefore.value.items).toContainEqual(expect.objectContaining({
      chat_id: childId, parent_chat_id: chatId, ref: 'lookup-child',
      project_path: executionDirs.project, archived: false,
    }));
    expect(childrenBefore.value.items[0]).not.toHaveProperty('turn_id');
    expect(await run(`return archive_chat(chat_id="${childId}")`)).toMatchObject({ status: 'ok', value: { chat_id: childId } });
    const childrenAfter = await run('return list_child_chats(limit=50)') as { value: { items: ListedItem[] } };
    expect(childrenAfter.value.items).toContainEqual(expect.objectContaining({ chat_id: childId, archived: true }));

    const details = await client.get<{ agentSessionId: string | null; agentId?: string }>(`/api/v1/chats/details?chatId=${chatId}`);
    const sessionId = details.agentSessionId;
    expect(typeof sessionId).toBe('string');
    const sessionFilter = `session:${sessionId}`;
    const bySession = await run(`return list_chats(filter=${JSON.stringify(sessionFilter)})`) as { value: { items: ListedItem[]; total: number; next_offset?: number } };
    expect(bySession).toMatchObject({ status: 'ok', effects: [] });
    expect(bySession.value.items.map(item => item.chat_id)).toEqual([chatId]);
    expect(bySession.value.total).toBe(1);
    expect(bySession.value.next_offset).toBeUndefined();
    for (const filter of [
      `session:"${sessionId}"`,
      `${sessionFilter} agent:${details.agentId ?? agentId}`,
      `agent:${details.agentId ?? agentId} ${sessionFilter} is:normal`,
    ]) {
      expect(await run(`return [x["chat_id"] for x in list_chats(filter=${JSON.stringify(filter)})["items"]]`))
        .toMatchObject({ status: 'ok', value: [chatId] });
    }
    for (const filter of ['session:no-such-native-session', `${sessionFilter} agent:no-such-agent`]) {
      const empty = await run(`return list_chats(filter=${JSON.stringify(filter)})`) as { value: { items: unknown[]; total: number } };
      expect(empty).toMatchObject({ status: 'ok', value: { items: [], total: 0 } });
      expect(empty.value).not.toHaveProperty('next_offset');
    }
    for (const unionFilter of [
      `session:nonexistent-session-one ${sessionFilter}`,
      `session:"missing session id" session:${sessionId}`,
    ]) {
      const union = await run(`return list_chats(filter=${JSON.stringify(unionFilter)})`) as { status: string; value: { items: Array<{ chat_id: string }>; total: number; next_offset?: number } };
      expect(union.status).toBe('ok');
      expect(union.value.items.map(item => item.chat_id)).toEqual([chatId]);
      expect(union.value.total).toBe(1);
      expect(union.value.next_offset).toBeUndefined();
    }
    for (const bad of ['session:', 'session:"   "']) {
      expect(await run(`return list_chats(filter=${JSON.stringify(bad)})`)).toMatchObject({ status: 'error', error: { code: 'VALIDATION_FAILED' } });
    }
    expect(await run(`return find_chat(${JSON.stringify(sessionId)})`)).toMatchObject({ status: 'error', error: { code: 'SYNTAX' } });

    const otherExecutor = executorId === 'local' ? '22222222-2222-4222-8222-222222222222' : 'local';
    await setExecutorScriptRules(fixture, { read_chats: 'allow' }, 'this-executor');
    for (const source of [
      `list_agents(executor_id=${JSON.stringify(otherExecutor)})`,
      `list_models(${JSON.stringify(agentId)}, executor_id=${JSON.stringify(otherExecutor)})`,
    ]) {
      expect(await run(`return ${source}`)).toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
    }
    const scoped = await run(`return [c["chat_id"] for c in list_chats(filter=${JSON.stringify(sessionFilter)})["items"]]`) as { value: string[] };
    expect(scoped.value).toEqual([chatId]);

    await setExecutorScriptRules(fixture, { read_chats: 'deny' }, 'this-executor');
    for (const source of ['list_chats()', `list_chats(filter=${JSON.stringify(sessionFilter)})`]) {
      expect(await run(`return ${source}`)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' } });
    }
    expect(await run('return list_agents(limit=5)')).toMatchObject({ status: 'ok', value: { executor_id: executorId } });
    expect(await run('return list_preambles(limit=5)')).toMatchObject({ status: 'ok' });
  });
}, 120_000);

test('Python list_preambles returns selectable metadata without contents', async () => {
  await withChatScripts('script-list-preambles', {}, async (fixture, _, __, run) => {
    const { client, executionDirs } = fixture;
    const route = '/api/v1/preambles';
    const save = async (title: string, preamble: Record<string, unknown>) => {
      const { revision } = await client.get<PreamblesSnapshot>(route);
      const response = await client.post<{ snapshot: PreamblesSnapshot }>(route, { expectedRevision: revision, preamble });
      const saved = response.snapshot.preambles.find(item => item.title === title);
      if (!saved) throw new Error(`Missing saved preamble ${title}`);
      return saved.id;
    };

    const pythonScript = [
      'def ping():',
      '    return 1',
      '',
      'preamble(name="Lookup role", description="Role description for lookup", groups={',
      '    "default": {"guidance": "Default secret guidance", "exports": [ping]},',
      '    "member": {"guidance": "Member secret guidance", "exports": [ping]},',
      '})',
    ].join('\n');
    const pythonId = await save('Lookup role', {
      enabled: false, title: 'Lookup role', snippetShortName: 'lookup', content: '', script: pythonScript, scope: { type: 'global' },
    });
    const textId = await save('Plain lookup note', {
      enabled: false, title: 'Plain lookup note', content: 'PLAIN-PREAMBLE-SECRET-BODY', scope: { type: 'global' },
    });
    const siblingDir = join(executionDirs.project, 'sibling-scope');
    await mkdir(siblingDir, { recursive: true });
    const projectId = await save('Sibling project rule', {
      enabled: true, title: 'Sibling project rule', content: 'SIBLING-SCOPE-SECRET',
      scope: { type: 'project-paths', rules: [{ projectPath: siblingDir, includeNested: false, executorId: client.executorId }] },
    });

    const result = await run('return list_preambles(limit=100)') as {
      status: string;
      value: { items: Array<Record<string, unknown> & { id: string }>; next_offset?: number };
    };
    expect(result.status).toBe('ok');
    const byId = new Map(result.value.items.map(item => [item.id, item]));
    expect(byId.get(pythonId)).toMatchObject({
      id: pythonId, kind: 'script', alias: 'lookup', title: 'Lookup role', is_default: false,
      description: 'Role description for lookup', scope: { type: 'global' },
    });
    expect([...(byId.get(pythonId)!.groups as string[])].sort()).toEqual(['default', 'member']);
    expect(byId.get(textId)).toMatchObject({ id: textId, kind: 'text', is_default: false, scope: { type: 'global' } });
    expect(byId.get(projectId)).toMatchObject({ id: projectId, is_default: true, scope: { type: 'project-paths' } });
    for (const item of result.value.items) {
      expect('content' in item).toBe(false);
      expect('script' in item).toBe(false);
    }
    expect('description' in byId.get(textId)!).toBe(false);
    expect('groups' in byId.get(textId)!).toBe(false);
    const serialized = JSON.stringify(result.value);
    for (const secret of ['PLAIN-PREAMBLE-SECRET-BODY', 'SIBLING-SCOPE-SECRET', 'Default secret guidance', 'Member secret guidance']) {
      expect(serialized).not.toContain(secret);
    }

    const firstPage = await run('return list_preambles(limit=1)') as { value: { items: Array<{ id: string }>; next_offset?: number } };
    const secondPage = await run('return list_preambles(limit=1, offset=1)') as { value: { items: Array<{ id: string }> } };
    expect(firstPage.value.items).toHaveLength(1);
    expect(firstPage.value.next_offset).toBe(1);
    expect(secondPage.value.items[0]!.id).toBe(result.value.items[1]!.id);
  });
}, 120_000);

test('list_child_chats ends a page at the 64 KiB limit with next_offset and no page envelope', async () => {
  await withIntegrationFixture('script-child-byte-pages', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'byte pages');
    const created: string[] = [];
    for (let batch = 0; batch < 2; batch++) {
      const started = await run([
        `turns = [start_child_chat("Synthetic byte page ${batch} " + str(i)) for i in range(9)]`,
        'return [t["chat_id"] for t in turns]',
      ].join('\n')) as { status: string; value: string[] };
      expect(started.status).toBe('ok');
      created.push(...started.value);
    }
    const longTitle = 'B'.repeat(4000);
    for (const id of created) await client.put('/api/v1/app/session-name', { chatId: id, title: longTitle });

    type Page = { status: string; value: { items: Array<{ chat_id: string }>; total: number; next_offset?: number } };
    let first: Page | undefined;
    for (let attempt = 0; attempt < 60; attempt++) {
      const page = await run('return list_child_chats(limit=100)') as Page;
      if (page.value.items.length > 0 && page.value.items.length < created.length) {
        first = page;
        break;
      }
      await Bun.sleep(50);
    }
    expect(first).toBeDefined();
    const firstValue = first!.value;
    expect(first!.status).toBe('ok');
    expect(firstValue.total).toBe(created.length);
    expect(firstValue.next_offset).toBe(firstValue.items.length);
    for (const absent of ['page', 'has_more', 'offset', 'limit']) expect(firstValue).not.toHaveProperty(absent);
    expect(Buffer.byteLength(JSON.stringify(firstValue))).toBeLessThanOrEqual(65_536);

    const second = await run(`return list_child_chats(limit=100, offset=${firstValue.next_offset})`) as Page;
    expect(second.value.total).toBe(created.length);
    expect(second.value.next_offset).toBeUndefined();
    const ids = [...firstValue.items, ...second.value.items].map(item => item.chat_id);
    expect(new Set(ids).size).toBe(created.length);
    expect(ids.slice().sort()).toEqual(created.slice().sort());
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'allow' }),
  });
}, 120_000);
