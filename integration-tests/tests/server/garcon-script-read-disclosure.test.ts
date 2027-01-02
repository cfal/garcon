import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import {
  directScriptRunner, prepareScriptWorkspace, scriptKeywords, setExecutorScriptRules, waitForApproval,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';

const prepareControllerWorkspace = prepareScriptWorkspace({
  archive_child_chat: 'allow', send_message: 'deny', delete_child_chat: 'allow', read_chats: 'allow',
});

type Runner = ReturnType<typeof directScriptRunner>;

async function finishedChild(fixture: IntegrationFixture, run: Runner, name: string) {
  const prompt = `Synthetic ${name} child`;
  const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
  const receipt = await run(`return start_child_chat(prompt=${JSON.stringify(prompt)})`);
  expect(receipt.status).toBe('ok');
  const child = (receipt.value as { chat_id: string }).chat_id;
  expect(receipt.value).not.toHaveProperty('turn_id');
  await withTimeout(held.received, 15_000, () => `Missing child request for ${prompt}`);
  const cursor = fixture.client.markEvents();
  expect(held.releaseText(`Answer of the ${name} child`)).toBe(true);
  await fixture.client.waitForTurnTerminal(child, undefined, { afterIndex: cursor });
  await fixture.client.waitForProcessing(child, false);
  return child;
}

test('a block returns what it read from children that it deletes', async () => {
  await withIntegrationFixture('script-read-and-delete', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'read and delete');
    const children = [await finishedChild(fixture, run, 'first'), await finishedChild(fixture, run, 'second')];
    const deleted = await run([
      `children = ${JSON.stringify(children)}`,
      'texts = [read_chat(chat)["messages"][-1]["message"]["content"] for chat in children]',
      'found = len(list_child_chats()["items"])',
      'for chat in children:',
      '    delete_child_chat(chat)',
      'return [texts, found, list_child_chats()["items"]]',
    ].join('\n'));
    expect(deleted).toMatchObject({
      status: 'ok',
      value: [['Answer of the first child', 'Answer of the second child'], 2, []],
      effects: children.map(chatId => ({ kind: 'delete_child_chat', chatId, status: 'accepted' })),
    });
    expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);
  }, { prepareControllerWorkspace });
}, 60_000);

async function blockAtRename(fixture: IntegrationFixture, parent: string, code: string[]) {
  const { client, fakeProviders: { openAi } } = fixture;
  const route = '/api/v1/chats/script-permissions';
  const policy = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`);
  const results = async () => (await client.getMessages(parent)).messages.flatMap(({ message }) => {
    const result = message.type === 'tool-result' ? parseGarconScriptResultContent(message.content) : null;
    return result ? [result] : [];
  });
  const earlier = (await results()).length;
  const content = 'Read and rename';
  const request = openAi.holdNext({ lastUserText: content });
  await client.runDirectChat({ chatId: parent, content, agent: fixture.directAgents.openAi });
  await withTimeout(request.received, 15_000, () => 'Missing parent request');
  const source = [...code, 'rename_chat("Renamed")', 'return rows'].join('\n');
  expect(request.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
  return {
    policy,
    decide: async (summary: RegExp, decision: 'allow-session' | 'allow-once') => {
      const { approvalId, operation } = await waitForApproval(policy);
      expect(operation.summary).toMatch(summary);
      await client.post(`${route}/decision`, { chatId: parent, approvalId, decision });
    },
    revoke: (grantId: string) => client.post(`${route}/revoke`, { chatId: parent, grantId }),
    result: async () => {
      const deadline = Date.now() + 15_000;
      while ((await results()).length === earlier && Date.now() < deadline) await Bun.sleep(25);
      return (await results())[earlier];
    },
  };
}

async function expectReadable(fixture: IntegrationFixture, parent: string, text: string, readable: boolean, after = 0) {
  const { client, fakeProviders: { openAi } } = fixture;
  const delivered = () => openAi.requests().slice(after).some(({ lastUserText }) =>
    lastUserText.startsWith('<garcon-script-result>') && lastUserText.includes(text));
  if (readable) await withTimeout((async () => { while (!delivered()) await Bun.sleep(25); })(), 15_000, () => 'Missing result');
  expect(delivered()).toBe(readable);
  if (!readable) expect(JSON.stringify((await client.getMessages(parent)).messages)).not.toContain(text);
  expect((await client.listChats()).sessions.find(chat => chat.id === parent)?.title === 'Renamed').toBe(readable);
}

test('one session approval covers two reads across an unrelated chat creation', async () => {
  await withIntegrationFixture('script-read-session', async fixture => {
    const parent = fixture.newChatId();
    const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'session read'), 'read');
    await setExecutorScriptRules(fixture, { read_chats: 'ask', manage_chats: 'ask' });
    const read = `rows = read_chat("${child}")`;
    const block = await blockAtRename(fixture, parent, [read, 'rename_chat("Between reads")', read]);
    await block.decide(/^Read a window/, 'allow-session');
    expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
    const chatId = fixture.newChatId();
    const turn = await fixture.client.startDirectChat({
      chatId, content: 'Unrelated chat', projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
    });
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
    await block.decide(/^rename_chat$/, 'allow-once');
    await block.decide(/^rename_chat$/, 'allow-once');
    expect(await block.result()).toMatchObject({ status: 'ok', effectCount: 2 });
    await expectReadable(fixture, parent, 'Answer of the read child', true);
    expect((await block.policy()).sessionGrants).toHaveLength(1);
  }, { prepareControllerWorkspace });
}, 60_000);

test('a revoked session approval hides what was read, also after the block deleted the source', async () => {
  await withIntegrationFixture('script-revoke-after-delete', async fixture => {
    const parent = fixture.newChatId();
    const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'revoke after delete'), 'read');
    await setExecutorScriptRules(fixture, { read_chats: 'ask', manage_chats: 'ask', delete_child_chat: 'allow' });
    const block = await blockAtRename(fixture, parent, [
      `rows = read_chat("${child}")`, `delete_child_chat("${child}")`,
    ]);
    await block.decide(/^Read a window/, 'allow-session');
    expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
    const { sessionGrants } = await block.policy();
    expect(sessionGrants).toHaveLength(1);
    await block.revoke(sessionGrants[0]!.grantId);
    await block.decide(/^rename_chat$/, 'allow-once');
    expect(await block.result()).toMatchObject({ status: 'error', code: 'PERMISSION_DENIED' });
    await expectReadable(fixture, parent, 'Answer of the read child', false);
    expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);
  }, { prepareControllerWorkspace });
}, 60_000);

const LATER_CHANGES: Record<string, ((fixture: IntegrationFixture, child: string) => Promise<unknown>) | null> = {
  'stays readable': null,
  'is hidden once the user moves the chat again': async ({ client, directAgents }, child) => {
    const { turnId } = await client.handoffDirectChat({ chatId: child, content: 'Moved by the user', agent: directAgents.openAi });
    await client.waitForTurnTerminal(child, turnId);
  },
  'is hidden once the user detaches the child': ({ client }, child) =>
    client.put('/api/v1/chats/parent', { chatId: child, parentChatId: null }),
  'is hidden once the user changes the Script permissions of the chat': async ({ client }, child) => {
    const route = '/api/v1/chats/script-permissions';
    const { transcriptViewId, agentOwnershipEpoch, policyRevision } = await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${child}`);
    await client.put(route, { chatId: child, transcriptViewId, agentOwnershipEpoch, policyRevision, chatScriptPermissions: 'off' });
  },
};

test('what was read before an own handoff follows later changes', async () => {
  await withIntegrationFixture('script-change-after-handoff', async fixture => {
    for (const [expected, change] of Object.entries(LATER_CHANGES)) {
      const requestBaseline = fixture.fakeProviders.openAi.requests().length;
      const { client, directAgents: { openAiResponses: other } } = fixture;
      const parent = fixture.newChatId();
      const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'change after handoff'), 'read');
      await setExecutorScriptRules(fixture, { run_child_chats: 'allow', read_chats: 'allow', manage_chats: 'ask' });
      const agent = scriptKeywords({
        agent_id: other.agentId, provider_id: other.provider.providerId, endpoint_id: other.provider.endpointId, model: other.provider.model,
      });
      const cursor = client.markEvents();
      const block = await blockAtRename(fixture, parent, [
        `rows = [list_child_chats(), read_chat("${child}"), read_chat("${child}", limit=1)]`,
        `resume_child_chat("${child}", "After handoff", ${agent})`,
      ]);
      expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
      await client.waitForTurnTerminal(child, undefined, { afterIndex: cursor });
      await client.waitForProcessing(child, false);
      expect((await client.getChatSnapshot(child)).chat.agentId).toBe(other.agentId);
      await change?.(fixture, child);
      await block.decide(/^rename_chat$/, 'allow-once');
      expect(await block.result(), expected).toMatchObject(change ? { status: 'error', code: 'PERMISSION_DENIED' } : { status: 'ok' });
      await expectReadable(fixture, parent, 'Answer of the read child', !change, requestBaseline);
    }
  }, { prepareControllerWorkspace });
}, 120_000);

test('a search result is hidden once the user turns search off, also after the block deleted the chat', async () => {
  await withIntegrationFixture('script-search-off-after-delete', async fixture => {
    const { client } = fixture;
    const parent = fixture.newChatId();
    const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'search then delete'), 'read');
    await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
    await client.waitForChatSearch({ query: 'Answer' }, result => result.results.some(({ chatId }) => chatId === child));
    await setExecutorScriptRules(fixture, { read_chats: 'allow', manage_chats: 'ask', delete_child_chat: 'allow' });
    const block = await blockAtRename(fixture, parent, [
      `rows = search_transcripts("Answer", filter="id:${child}")`, `delete_child_chat("${child}")`,
    ]);
    expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
    await client.updateSettings({ features: { transcriptSearch: { enabled: false } } });
    await block.decide(/^rename_chat$/, 'allow-once');
    expect(await block.result()).toMatchObject({ status: 'error', code: 'PERMISSION_DENIED' });
    await expectReadable(fixture, parent, 'Answer of the read child', false);
  }, { prepareControllerWorkspace });
}, 60_000);

test('an old transcript still loads its stored watch update and styled row', async () => {
  await withIntegrationFixture('script-stored-watch-history', async fixture => {
    const { client, directAgents } = fixture;
    const chatId = fixture.newChatId();
    const started = await client.startDirectChat({
      chatId, content: 'Synthetic old transcript', projectPath: fixture.executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
    try {
      const view = store.currentView(chatId);
      if (!view) throw new Error('Missing old transcript view');
      const at = '2026-01-01T00:00:00.000Z';
      store.append(chatId, view.viewId, [
        {
          kind: 'notice', at, message: 'Script update recorded.',
          detail: {
            type: 'script-update', invocationId: '11111111-1111-4111-8111-111111111111',
            requestViewId: view.viewId, requestOrdinal: 1, updateId: 'watch:0',
            kind: 'watch', status: 'ok', count: 1,
          },
        },
        {
          kind: 'notice', at, message: '## Old child\n\nStored answer',
          detail: {
            type: 'cli-row', clientMessageId: 'synthetic-old-watch-row',
            presentation: { style: 'info' }, format: 'markdown', title: 'Old watch', disclosure: 'collapsed',
          },
        },
      ]);
    } finally {
      store.close();
    }
    await fixture.restartGarcon();
    const messages = (await fixture.client.getMessages(chatId, { limit: 100 })).messages.map(({ message }) => message);
    expect(messages).toContainEqual(expect.objectContaining({
      type: 'garcon-script-update', updateId: 'watch:0', kind: 'watch', status: 'ok', count: 1,
    }));
    expect(messages).toContainEqual(expect.objectContaining({
      type: 'cli-row', content: '## Old child\n\nStored answer', title: 'Old watch',
      presentation: { style: 'info' }, format: 'markdown', disclosure: 'collapsed',
    }));
  }, { prepareControllerWorkspace });
}, 60_000);
