import { expect, test } from 'bun:test';
import { parseGarconScriptResultContent, type CliRowMessage, type GarconScriptUpdateMessage } from '../../../contract/chat-types.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import {
  directScriptRunner, prepareScriptWorkspace, resultFromModelInput, scriptKeywords, setExecutorScriptRules, waitForApproval, workflowDecision,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

const prepareControllerWorkspace = prepareScriptWorkspace({
  archive_child_chat: 'allow', send_message: 'deny', delete_child_chat: 'allow',
});

type Turn = { chat_id: string; turn_id: string };
type WatchTurn = Turn & {
  title?: string; status: string; text?: string; next_offset?: number; incomplete?: boolean;
};
type Runner = ReturnType<typeof directScriptRunner>;

const isWatchNotice = (text: string) => text.startsWith('<garcon-script-result>') && text.includes('"turns":');
const section = (turn: WatchTurn, text: string) => `## ${turn.title ?? turn.chat_id}\n\n${text}`;

async function launch(fixture: IntegrationFixture, run: Runner, prompt: string, title?: string) {
  const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
  const receipt = await run(`return start_child_chat(prompt=${JSON.stringify(prompt)}${title === undefined ? '' : `, title=${JSON.stringify(title)}`})`);
  expect(receipt.status).toBe('ok');
  const turn = receipt.value as Turn;
  await withTimeout(held.received, 15_000, () => `Missing child request for ${prompt}`);
  return { turn, held, prompt };
}

async function registerWatch(fixture: IntegrationFixture, parent: string, run: Runner, turns: Turn[], options: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  const callback = openAi.holdNext({ matchesLastUserText: isWatchNotice });
  const receipt = await run(`return watch_child_turns(turns=${JSON.stringify(turns)}${options})`);
  expect(receipt.status).toBe('ok');
  const watchId = (receipt.value as { watch_id: string }).watch_id;
  const requestOrdinal = receipt.requestOrdinal;
  if (typeof requestOrdinal !== 'number') throw new Error('Missing watch request ordinal');
  async function receive() {
    const aggregate = await withTimeout(callback.received, 15_000, () => 'Missing watch notice');
    const cursor = client.markEvents();
    expect(callback.releaseText('Synthetic watch notice received')).toBe(true);
    expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    return resultFromModelInput(aggregate.lastUserText);
  }
  async function evidence() {
    const messages = (await client.getMessages(parent)).messages.map(({ message }) => message);
    const rows = messages.filter((message): message is CliRowMessage => message.type === 'cli-row');
    const updates = messages.filter((message): message is GarconScriptUpdateMessage => message.type === 'garcon-script-update'
      && message.updateId === 'watch:0' && message.requestOrdinal === requestOrdinal);
    return { rows, updates };
  }
  return { watchId, receive, evidence };
}

function watchTurns(result: Record<string, unknown>) {
  return (result.value as { turns: WatchTurn[] }).turns;
}

test('a watch registered in a browser turn wakes an idle chat in an automatic turn', async () => {
  await withIntegrationFixture('script-watch-approval', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const child = await launch(fixture, run, 'Synthetic watched task');
    const notice = openAi.holdNext({ matchesLastUserText: isWatchNotice });
    expect(await run(`return watch_child_turns(turns=${JSON.stringify([child.turn])})`)).toMatchObject({ status: 'ok' });
    await client.waitForProcessing(parent, false);
    expect(child.held.releaseText('Synthetic result')).toBe(true);
    await notice.received;
    const receipt = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    expect(notice.releaseText('<garcon-script>\nreturn rename_chat("Reviewed")\n</garcon-script>')).toBe(true);
    await workflowDecision(client, parent, card => {
      expect(card.automaticTurn).toBe(true);
    }, 'deny')();
    expect((await receipt.received).lastUserText).toContain('USER_DENIED');
    expect(receipt.releaseText('Received.')).toBe(true);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 60_000);

test('watch_child_turns brings complete results in one notice and one styled row without archiving', async () => {
  await withIntegrationFixture('script-watch-complete-results', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const answer = (label: string) => `${label} ${'detail '.repeat(600)}END`;
    const design = await launch(fixture, run, 'Synthetic design request', 'Synthetic design review');
    const testing = await launch(fixture, run, 'Synthetic test request', 'Synthetic test report');
    const watch = await registerWatch(fixture, parent, run, [design.turn, testing.turn],
      ', ref="batch", type="info", title="Children results", collapsible=True');
    expect(design.held.releaseText(answer('Design'))).toBe(true);
    expect(testing.held.releaseText(answer('Testing'))).toBe(true);
    const result = await watch.receive();
    expect(result).toMatchObject({ status: 'ok', value: { watch_id: watch.watchId, ref: 'batch' } });
    const turns = watchTurns(result);
    expect(turns).toEqual([
      { ...design.turn, title: 'Synthetic design review', status: 'completed', text: answer('Design'), incomplete: false },
      { ...testing.turn, title: 'Synthetic test report', status: 'completed', text: answer('Testing'), incomplete: false },
    ]);
    const { rows, updates } = await watch.evidence();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      type: 'cli-row', presentation: { style: 'info' }, format: 'markdown', title: 'Children results', disclosure: 'collapsed',
      content: [section(turns[0]!, answer('Design')), section(turns[1]!, answer('Testing'))].join('\n\n'),
    });
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({ kind: 'watch', status: 'ok', count: 2 });
    const { sessions } = await fixture.client.listChats();
    for (const child of [design.turn, testing.turn]) {
      expect(sessions.find(chat => chat.id === child.chat_id)).toMatchObject({ isArchived: false });
    }
  }, { prepareControllerWorkspace });
}, 90_000);

test('results too long for one script result get the same share and continue with get_child_turn', async () => {
  await withIntegrationFixture('script-watch-shared-result', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const big = 'ab"\\\nc'.repeat(12_000);
    const children = [await launch(fixture, run, 'Synthetic long alpha'), await launch(fixture, run, 'Synthetic long beta')];
    const watch = await registerWatch(fixture, parent, run, children.map(child => child.turn), ', type="error", title="Long results"');
    for (const child of children) expect(child.held.releaseText(big)).toBe(true);
    const result = await watch.receive();
    const turns = watchTurns(result);
    expect(turns.map(turn => turn.chat_id)).toEqual(children.map(child => child.turn.chat_id));
    for (const turn of turns) expect(turn).not.toHaveProperty('title');
    const encoded = Buffer.byteLength(JSON.stringify(result.value));
    expect(encoded).toBeLessThanOrEqual(65_536);
    expect(encoded).toBeGreaterThan(40_000);
    for (const [index, child] of children.entries()) {
      const turn = turns[index]!;
      expect(turn.status).toBe('completed');
      expect(turn.text!.length).toBeGreaterThan(1_000);
      expect(turn.text!.length).toBeLessThan(big.length);
      expect(turn.text!.length).toBe(turns[1 - index]!.text!.length);
      expect(big.startsWith(turn.text!)).toBe(true);
      expect(turn.next_offset).toBe(turn.text!.length);
      let rest = '';
      for (let offset = turn.next_offset; offset !== undefined;) {
        const page = await run(`return get_child_turn(${JSON.stringify(child.turn)}, offset=${offset})`);
        expect(page.status).toBe('ok');
        rest += (page.value as { text: string }).text;
        offset = (page.value as { next_offset?: number }).next_offset;
      }
      expect(rest).toBe(big.slice(turn.next_offset));
    }
    const { rows, updates } = await watch.evidence();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      presentation: { style: 'error' }, format: 'markdown', title: 'Long results', disclosure: 'expanded',
      content: turns.map(turn => `## ${turn.chat_id}\n\n${turn.text}`).join('\n\n'),
    });
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({ kind: 'watch', status: 'ok', count: 2 });
  }, { prepareControllerWorkspace });
}, 90_000);

test('a failed or stopped child is named as such next to a completed one', async () => {
  await withIntegrationFixture('script-watch-unfinished-children', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const done = await launch(fixture, run, 'Synthetic finished review');
    const failing = await launch(fixture, run, 'Synthetic failing check');
    const stopped = await launch(fixture, run, 'Synthetic stopped scan');
    const watch = await registerWatch(fixture, parent, run, [done.turn, failing.turn, stopped.turn],
      ', color="abcdef,#123456", title="Check results"');
    expect(done.held.releaseText('Synthetic complete answer')).toBe(true);
    const aborted = stopped.held.expectAbort();
    expect(await run(`return stop_child_chat("${stopped.turn.chat_id}")`)).toMatchObject({
      status: 'ok', value: { chat_id: stopped.turn.chat_id },
    });
    await aborted;
    expect(failing.held.releaseStreamError('Synthetic stream failure')).toBe(true);
    const turns = watchTurns(await watch.receive());
    expect(turns).toEqual([
      { ...done.turn, status: 'completed', text: 'Synthetic complete answer', incomplete: false },
      { ...failing.turn, status: 'failed', text: expect.stringContaining('Synthetic stream failure'), incomplete: false },
      { ...stopped.turn, status: 'interrupted', incomplete: false },
    ]);
    const { rows, updates } = await watch.evidence();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      presentation: { style: 'custom', customStyle: { lightAccent: '#abcdef', darkAccent: '#123456' } },
      format: 'markdown', title: 'Check results', disclosure: 'expanded',
      content: [
        section(turns[0]!, 'Synthetic complete answer'),
        section(turns[1]!, `The turn did not complete: ${turns[1]!.text}`),
        section(turns[2]!, 'The turn did not complete.'),
      ].join('\n\n'),
    });
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({ kind: 'watch', status: 'error', code: 'WATCH_MEMBER_FAILED', count: 3 });
  }, { prepareControllerWorkspace });
}, 90_000);

test('a watch without style options adds no row, and a deleted child stays without text', async () => {
  await withIntegrationFixture('script-watch-plain-and-lost', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const first = await launch(fixture, run, 'Synthetic plain first');
    const second = await launch(fixture, run, 'Synthetic plain second');
    const plain = await registerWatch(fixture, parent, run, [first.turn, second.turn], '');
    expect(first.held.releaseText('First plain answer')).toBe(true);
    expect(second.held.releaseText('Second plain answer')).toBe(true);
    expect(watchTurns(await plain.receive())).toEqual([
      { ...first.turn, status: 'completed', text: 'First plain answer', incomplete: false },
      { ...second.turn, status: 'completed', text: 'Second plain answer', incomplete: false },
    ]);
    const plainEvidence = await plain.evidence();
    expect(plainEvidence.rows).toEqual([]);
    expect(plainEvidence.updates).toHaveLength(1);

    const kept = await launch(fixture, run, 'Synthetic kept child');
    const lost = await launch(fixture, run, 'Synthetic lost child');
    const styled = await registerWatch(fixture, parent, run, [lost.turn, kept.turn], ', title="After the loss", collapsible=True');
    expect(await run(`return delete_child_chat("${lost.turn.chat_id}")`)).toMatchObject({
      status: 'error', error: { code: 'CHILD_COMMAND_REFUSED' },
    });
    const aborted = lost.held.expectAbort();
    expect(await run(`return stop_child_chat("${lost.turn.chat_id}")`)).toMatchObject({ status: 'ok' });
    expect(await run(`return delete_child_chat("${lost.turn.chat_id}")`)).toMatchObject({
      status: 'ok', value: { chat_id: lost.turn.chat_id },
    });
    await aborted;
    expect(kept.held.releaseText('Kept child answer')).toBe(true);
    const turns = watchTurns(await styled.receive());
    expect(turns).toEqual([
      { ...lost.turn, status: 'unknown', incomplete: true },
      { ...kept.turn, status: 'completed', text: 'Kept child answer', incomplete: false },
    ]);
    const { rows, updates } = await styled.evidence();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      presentation: { style: 'notice' }, format: 'markdown', title: 'After the loss', disclosure: 'collapsed',
      content: `${section(turns[0]!, 'The turn did not complete.')}\n\n${section(turns[1]!, 'Kept child answer')}`,
    });
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({ kind: 'watch', status: 'unknown', code: 'WATCH_RESULT_UNKNOWN', count: 2 });
  }, { prepareControllerWorkspace });
}, 90_000);

async function finishedChild(fixture: IntegrationFixture, run: Runner, name: string) {
  const child = await launch(fixture, run, `Synthetic ${name} child`);
  expect(child.held.releaseText(`Answer of the ${name} child`)).toBe(true);
  await fixture.client.waitForTurnTerminal(child.turn.chat_id, child.turn.turn_id);
  await fixture.client.waitForProcessing(child.turn.chat_id, false);
  return child.turn;
}

test('a block returns what it read from children that it deletes', async () => {
  await withIntegrationFixture('script-read-and-delete', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'read and delete');
    const children = [await finishedChild(fixture, run, 'first'), await finishedChild(fixture, run, 'second')];
    const deleted = await run([
      `turns = ${JSON.stringify(children)}`,
      'texts = [get_child_turn(turn)["text"] for turn in turns]',
      'found = len(list_child_chats()["items"])',
      'for turn in turns:',
      '    delete_child_chat(turn["chat_id"])',
      'return [texts, found, list_child_chats()["items"]]',
    ].join('\n'));
    expect(deleted).toMatchObject({
      status: 'ok',
      value: [['Answer of the first child', 'Answer of the second child'], 2, []],
      effects: children.map(turn => ({ kind: 'delete_child_chat', chatId: turn.chat_id, status: 'accepted' })),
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

async function expectReadable(fixture: IntegrationFixture, parent: string, text: string, readable: boolean) {
  const { client, fakeProviders: { openAi } } = fixture;
  const delivered = () => openAi.requests().some(({ lastUserText }) =>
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
    const read = `rows = read_chat("${child.chat_id}")`;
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
      `rows = read_chat("${child.chat_id}")`, `delete_child_chat("${child.chat_id}")`,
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

for (const [expected, change] of Object.entries(LATER_CHANGES)) {
  test(`what was read before an own handoff ${expected}`, async () => {
    await withIntegrationFixture('script-change-after-handoff', async fixture => {
      const { client, directAgents: { openAiResponses: other } } = fixture;
      const parent = fixture.newChatId();
      const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'change after handoff'), 'read');
      await setExecutorScriptRules(fixture, { run_child_chats: 'allow', read_chats: 'allow', manage_chats: 'ask' });
      const agent = scriptKeywords({
        agent_id: other.agentId, provider_id: other.provider.providerId, endpoint_id: other.provider.endpointId, model: other.provider.model,
      });
      const cursor = client.markEvents();
      const block = await blockAtRename(fixture, parent, [
        `rows = [list_child_chats(), get_child_turn(${JSON.stringify(child)}), read_chat("${child.chat_id}")]`,
        `resume_child_chat("${child.chat_id}", "After handoff", ${agent})`,
      ]);
      expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
      await client.waitForTurnTerminal(child.chat_id, undefined, { afterIndex: cursor });
      await client.waitForProcessing(child.chat_id, false);
      expect((await client.getChatSnapshot(child.chat_id)).chat.agentId).toBe(other.agentId);
      await change?.(fixture, child.chat_id);
      await block.decide(/^rename_chat$/, 'allow-once');
      expect(await block.result()).toMatchObject(change ? { status: 'error', code: 'PERMISSION_DENIED' } : { status: 'ok' });
      await expectReadable(fixture, parent, 'Answer of the read child', !change);
    }, { prepareControllerWorkspace });
  }, 60_000);
}

test('a search result is hidden once the user turns search off, also after the block deleted the chat', async () => {
  await withIntegrationFixture('script-search-off-after-delete', async fixture => {
    const { client } = fixture;
    const parent = fixture.newChatId();
    const child = await finishedChild(fixture, directScriptRunner(fixture, parent, 'search then delete'), 'read');
    await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
    await client.waitForChatSearch({ query: 'Answer' }, result => result.results.some(({ chatId }) => chatId === child.chat_id));
    await setExecutorScriptRules(fixture, { read_chats: 'allow', manage_chats: 'ask', delete_child_chat: 'allow' });
    const block = await blockAtRename(fixture, parent, [
      `rows = search_transcripts("Answer", filter="id:${child.chat_id}")`, `delete_child_chat("${child.chat_id}")`,
    ]);
    expect((await waitForApproval(block.policy)).operation.summary).toBe('rename_chat');
    await client.updateSettings({ features: { transcriptSearch: { enabled: false } } });
    await block.decide(/^rename_chat$/, 'allow-once');
    expect(await block.result()).toMatchObject({ status: 'error', code: 'PERMISSION_DENIED' });
    await expectReadable(fixture, parent, 'Answer of the read child', false);
  }, { prepareControllerWorkspace });
}, 60_000);

test('a child without a chat name gets no title from its first message and its chat ID as heading', async () => {
  await withIntegrationFixture('script-watch-untitled-child', async fixture => {
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'watch request');
    const child = await launch(fixture, run, 'Synthetic private first message');
    const sibling = await launch(fixture, run, 'Another private first message');
    const watch = await registerWatch(fixture, parent, run, [child.turn, sibling.turn], ', type="info", title="Untitled children"');
    expect(child.held.releaseText('Synthetic untitled answer')).toBe(true);
    expect(sibling.held.releaseText('Synthetic sibling answer')).toBe(true);
    const turns = watchTurns(await watch.receive());
    expect(turns).toEqual([
      { ...child.turn, status: 'completed', text: 'Synthetic untitled answer', incomplete: false },
      { ...sibling.turn, status: 'completed', text: 'Synthetic sibling answer', incomplete: false },
    ]);
    const evidence = JSON.stringify(await watch.evidence());
    expect(evidence).not.toContain('Synthetic private first message');
    expect(evidence).not.toContain('Another private first message');
    expect((await watch.evidence()).rows[0]?.content).toBe(
      `## ${child.turn.chat_id}\n\nSynthetic untitled answer\n\n## ${sibling.turn.chat_id}\n\nSynthetic sibling answer`);
  }, { prepareControllerWorkspace });
}, 90_000);
