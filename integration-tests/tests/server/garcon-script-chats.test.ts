import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatScriptPolicySnapshot, ExecutorScriptPolicySnapshot, ScriptDefaults } from '../../../contract/script-permissions.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

type RunScript = (source: string, pending?: () => Promise<void>) => Promise<unknown>;

function withChatScripts(
  name: string,
  scriptDefaults: ScriptDefaults,
  exercise: (fixture: IntegrationFixture, chatId: string, recipient: string, run: RunScript) => Promise<void>,
) {
  return withIntegrationFixture(name, async fixture => {
    const { client, directAgents, executionDirs, fakeProviders } = fixture;
    if (client.executorId !== 'local') {
      const route = `/api/v1/script-permissions/executors/${client.executorId}`;
      const { policyRevision, cliPermissions, allowExecutorManagement } = await client.get<ExecutorScriptPolicySnapshot>(route);
      await client.put(route, { policyRevision, cliPermissions, allowExecutorManagement, scriptLimits: { allowWorkspaceReads: true } });
    }
    const chatId = fixture.newChatId();
    const recipient = fixture.newChatId();
    const projectPath = executionDirs.project;
    const seed = await client.startDirectChat({
      chatId: recipient, content: 'Synthetic recipient', projectPath, agent: directAgents.openAiResponses,
    });
    expect((await client.waitForTurnTerminal(recipient, seed.turnId)).type).toBe('agent-run-finished');
    let sequence = 0;
    async function run(source: string, pending?: () => Promise<void>): Promise<unknown> {
      const content = `Synthetic chat operation ${++sequence}`;
      const initial = fakeProviders.openAi.holdNext({ lastUserText: content });
      const reply = fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const input = { chatId, content, projectPath, agent: directAgents.openAi };
      const turn = sequence === 1 ? await client.startDirectChat(input) : await client.runDirectChat(input);
      await withTimeout(initial.received, 15_000, () => `Missing initial request for ${source}`);
      expect(initial.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBeTrue();
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      await pending?.();
      const { lastUserText } = await withTimeout(reply.received, 15_000, () => `Missing result for ${source}`);
      const cursor = client.markEvents();
      expect(reply.releaseText('Synthetic acknowledgement')).toBeTrue();
      expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
      const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(lastUserText);
      if (!match) throw new Error(`Malformed result for ${source}`);
      return JSON.parse(match[1]);
    }
    await exercise(fixture, chatId, recipient, run);
    expect(fakeProviders.openAiResponses.requests().map(request => request.lastUserText)).toEqual(['Synthetic recipient']);
  }, {
    prepareControllerWorkspace: async ({ workspace }) => {
      await seedCurrentWorkspace(workspace);
      await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
        scriptPermissions: {
          scriptsEnabled: true, scriptDefaults, localScriptLimits: { allowWorkspaceReads: true },
          cliDefaults: { rules: {}, scope: 'this-executor' },
        },
      }));
    },
  });
}

function accepted(operation: string) {
  return { kind: 'workspace', operation, callIndex: 0, status: 'accepted' };
}

async function waitForApproval(read: () => Promise<ChatScriptPolicySnapshot>) {
  const deadline = Date.now() + 10_000;
  do {
    const { approval } = await read();
    if (approval) return approval;
    await Bun.sleep(25);
  } while (Date.now() < deadline);
  throw new Error('Missing approval for the large presentation row');
}

for (const permission of ['allow', 'ask'] as const) {
  test(`Python add_row persists the full large body with ${permission} permission`, async () => {
    await withChatScripts(`script-large-row-${permission}`, { add_row: permission }, async ({ client }, chatId, _, run) => {
      const body = 'q'.repeat(13_000);
      const route = '/api/v1/chats/script-permissions';
      const rows = async () => (await client.getMessages(chatId)).messages.filter(entry => entry.message.type === 'cli-row');
      async function approve() {
        const pending = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
        expect(pending.operation.summary).toBe('Append a display-only transcript row');
        for (const detail of pending.operation.details) {
          expect(Buffer.byteLength(detail)).toBeLessThanOrEqual(3_000);
        }
        const encoded = JSON.stringify({ body });
        const preview = pending.operation.details.find(detail => detail.startsWith(encoded.slice(0, 32)));
        expect(preview?.endsWith(`… [preview truncated, ${Buffer.byteLength(encoded)} bytes total]`)).toBeTrue();
        expect(await rows()).toHaveLength(0);
        await client.post(`${route}/decision`, { chatId, approvalId: pending.approvalId, decision: 'allow-once' });
      }
      const result = await run('return add_row({"body": "q" * 13000})', permission === 'ask' ? approve : undefined);
      const appended = await rows();
      expect(appended).toHaveLength(1);
      expect(appended[0]!.message).toMatchObject({ content: body });
      expect(result).toMatchObject({
        status: 'ok', effects: [accepted('add_row')],
        value: { chat_id: chatId, ordinal: appended[0]!.ordinal, duplicate: false },
      });
    });
  }, 90_000);
}

test('Python self rows do not grant permission to append to another chat', async () => {
  await withChatScripts('script-row-denial', { add_row: 'allow', add_row_other: 'deny' }, async ({ client }, chatId, recipient, run) => {
    const before = await client.getMessages(recipient);
    const result = await run('return add_row({"body": "Synthetic self notice"})');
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
    expect(await run(`return add_row({"chat_id": "${recipient}", "body": "Denied"})`)).toMatchObject({
      status: 'error', error: { function: 'add_row', code: 'PERMISSION_DENIED', phase: 'host' }, effects: [],
    });
    expect((await client.getMessages(recipient)).messages).toEqual(before.messages);
  });
}, 90_000);

test('Python presentation rows deduplicate across turns without starting recipient work', async () => {
  await withChatScripts('script-row-retry', { add_row_other: 'allow', chat_status: 'allow' }, async ({ client, directAgents }, _, recipient, run) => {
    const before = await client.getMessages(recipient);
    const source = `return add_row({"chat_id": "${recipient}", "body": "**Synthetic**", "title": " Report ", "type": "custom", "color": "ABCDEF,#123456", "markdown": True, "collapsible": True, "ref": "report-1"})`;
    const first = await run(source);
    const retry = await run(source);
    expect(await run(source.replace('**Synthetic**', 'Changed'))).toMatchObject({
      status: 'error', error: { code: 'IDEMPOTENCY_CONFLICT', phase: 'host', callIndex: 0 },
      effects: [{ ...accepted('add_row'), status: 'rejected' }],
    });
    expect(await run(`return chat_status({"chat_id": "${recipient}"})`)).toMatchObject({
      status: 'ok', effects: [],
      value: {
        chat_id: recipient, executor_id: client.executorId, agent_id: directAgents.openAiResponses.agentId,
        phase: 'idle', queue_count: 0, queue_paused: false,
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
    expect(first).toMatchObject({ status: 'ok', value: { ...receipt, duplicate: false }, effects: [accepted('add_row')] });
    expect(retry).toMatchObject({ status: 'ok', value: { ...receipt, duplicate: true }, effects: [accepted('add_row')] });
  });
}, 90_000);

test('Python status and catalogs resolve the emitting executor and configured model', async () => {
  await withChatScripts('script-chat-catalog', { chat_status: 'allow', discover_agents: 'allow' }, async ({ client, directAgents }, chatId, _, run) => {
    const { agentId, provider } = directAgents.openAi;
    const executorId = client.executorId;
    const options = { agent_id: agentId, provider_id: provider.providerId, endpoint_id: provider.endpointId, limit: 1, offset: 0 };
    expect(await run([
      'current = chat_status()',
      'first = list_agents({"limit": 1})',
      'rest = list_agents({"offset": first["next_offset"], "limit": 100})',
      `models = list_models(${JSON.stringify(options)})`,
      'return {"current": current, "first": first, "rest": rest, "models": models}',
    ].join('\n'))).toMatchObject({
      status: 'ok', effects: [],
      value: {
        current: { chat_id: chatId, executor_id: executorId, agent_id: agentId },
        first: { executor_id: executorId, next_offset: 1, items: [{ agent_id: expect.any(String), label: expect.any(String) }] },
        rest: { executor_id: executorId, items: expect.arrayContaining([expect.objectContaining({ agent_id: expect.any(String), label: expect.any(String) })]) },
        models: { executor_id: executorId, items: [{ model: provider.model, label: expect.any(String), provider_id: provider.providerId, endpoint_id: provider.endpointId }] },
      },
    });
  });
}, 90_000);

test('Python metadata changes are visible in the chat list and reversible', async () => {
  await withChatScripts('script-chat-metadata', { manage_chats: 'allow' }, async ({ client }, _, recipient, run) => {
    async function change(operation: string, options: Record<string, unknown>, expected: Record<string, unknown>) {
      const source = `return ${operation}(${JSON.stringify({ chat_id: recipient, ...options })})`;
      expect(await run(source)).toMatchObject({
        status: 'ok', value: { chat_id: recipient, success: true }, effects: [accepted(operation)],
      });
      expect((await client.listChats()).sessions.find(chat => chat.id === recipient)).toMatchObject(expected);
    }
    await change('rename_chat', { title: 'Synthetic report' }, { title: 'Synthetic report' });
    await change('set_chat_tags', { tags: ['alpha', 'beta'] }, { tags: ['alpha', 'beta'] });
    await change('pin_chat', {}, { isPinned: true });
    await change('unpin_chat', {}, { isPinned: false });
    await change('archive_chat', {}, { isArchived: true });
    await change('unarchive_chat', {}, { isArchived: false });
    await change('set_chat_tags', { tags: [] }, { tags: [], title: 'Synthetic report' });
  });
}, 120_000);
