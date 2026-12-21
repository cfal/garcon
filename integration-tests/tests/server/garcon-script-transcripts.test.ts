import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { expect, test } from 'bun:test';
import { directScriptRunner, setExecutorScriptRules, prepareScriptWorkspace } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

interface DocumentPage {
  chat_id: string;
  document: string;
  total_bytes: number;
  next_cursor?: string;
}

function firstPageCursor(page: DocumentPage, chatId: string, total: number) {
  const { next_cursor: cursor, document } = page;
  expect(typeof cursor).toBe('string');
  expect(page.chat_id).toBe(chatId);
  expect(page.total_bytes).toBe(total);
  expect(Buffer.byteLength(document)).toBeGreaterThan(0);
  expect(Buffer.byteLength(document)).toBeLessThanOrEqual(17);
  return cursor;
}

const prepareControllerWorkspace = prepareScriptWorkspace({
  read_chat: 'allow', read_chat_details: 'allow', search_transcripts: 'allow', export_chat: 'allow',
  add_row_other: 'allow', fork_chat: 'allow', copy_history: 'allow', manage_chats: 'deny',
});

function scriptRunner(fixture: IntegrationFixture, chatId: string) {
  return directScriptRunner(fixture, chatId, 'transcript request');
}

async function seedChat(fixture: IntegrationFixture, content: string) {
  const chatId = fixture.newChatId();
  const turn = await fixture.client.startDirectChat({
    chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
  });
  expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
  return chatId;
}

const denied = {
  status: 'error', effects: [], error: { phase: 'host', callIndex: 0, code: 'PERMISSION_DENIED' },
};

test('Python transcript filters, search order and paged projections', async () => {
  await withIntegrationFixture('script-transcripts', async fixture => {
    const { client } = fixture;
    await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
    const content = 'Synthetic transcriptmarker café';
    const source = await seedChat(fixture, content);
    const newer = await seedChat(fixture, 'Second transcriptmarker');
    const turn = await client.runDirectChat({
      chatId: source, content: 'Latest activity', agent: fixture.directAgents.openAi,
    });
    expect((await client.waitForTurnTerminal(source, turn.turnId)).type).toBe('agent-run-finished');
    const ranked = await client.waitForChatSearch(
      { query: 'transcriptmarker', sort: 'relevance' },
      ({ results }) => results.length === 2,
    );
    const emitter = fixture.newChatId();
    const run = scriptRunner(fixture, emitter);
    const search = await run([
      'query = "transcript" + "marker"',
      ...['created', 'activity', 'relevance'].map(sort =>
        `${sort} = search_transcripts(query, sort="${sort}")["results"]`),
      'return [[r[0]["chat_id"], r[1]["chat_id"]] for r in [created, activity, relevance]]',
    ].join('\n'));
    expect(search).toMatchObject({
      status: 'ok', effects: [], value: [[newer, source], [source, newer], ranked.results.map(hit => hit.chatId)],
    });

    expect(await run(`return add_row(chat_id="${source}", body="Synthetic diagnostic")`))
      .toMatchObject({ status: 'ok', value: { chat_id: source, duplicate: false } });
    await setExecutorScriptRules(fixture, { read_chat_details: 'deny' });
    expect(await run(`return read_chat("${source}", include=["diagnostics"])`)).toMatchObject(denied);
    expect(await run(`return read_chat("${source}")["chat_id"]`)).toMatchObject({ status: 'ok', value: source });
    await setExecutorScriptRules(fixture, { read_chat_details: 'allow' });
    const read = await run([
      `plain = read_chat("${source}")`,
      `included = read_chat(chat_id="${source}", include=["diagnostics", "tool-calls"])`,
      'return [plain["messages"], included["messages"]]',
    ].join('\n'));
    expect(read.status).toBe('ok');
    expect(read.effects).toEqual([]);
    const [plain, included] = read.value as unknown[][];
    const row = expect.objectContaining({ message: expect.objectContaining({ type: 'cli-row', content: 'Synthetic diagnostic' }) });
    expect(plain).not.toContainEqual(row);
    expect(included).toContainEqual(row);

    for (const operation of ['export_chat', 'export_handoff']) {
      const options = operation === 'export_chat'
        ? `chat_id="${source}", format="markdown", exclude=["diagnostics"]`
        : `chat_id="${source}", context_window_size=8192`;
      const result = await run([
        `first = ${operation}(${options}, limit_bytes=17)`,
        `last = ${operation}(${options}, cursor=first["next_cursor"])`,
        `whole = ${operation}(${options})`,
        'return [first, last, whole]',
      ].join('\n'));
      expect(result.status).toBe('ok');
      const [first, last, whole] = result.value as [DocumentPage, DocumentPage, DocumentPage];
      const total = Buffer.byteLength(whole.document);
      expect(whole.document).toContain('transcriptmarker');
      if (operation === 'export_chat') expect(whole.document).not.toContain('Synthetic diagnostic');
      firstPageCursor(first, source, total);
      expect(result.effects).toEqual([]);
      expect(last).toEqual({ chat_id: source, total_bytes: total, document: whole.document.slice(first.document.length) });
      expect(whole).toEqual({ chat_id: source, total_bytes: total, document: first.document + last.document });
    }
    await setExecutorScriptRules(fixture, { export_chat: 'deny' });
    for (const name of ['export_chat', 'export_handoff']) {
      expect(await run(`return ${name}(chat_id="${source}")`)).toMatchObject(denied);
    }
  }, { prepareControllerWorkspace });
}, 120_000);

test('Python self-chat cursors preserve the original document across turns', async () => {
  await withIntegrationFixture('script-self-pages', async fixture => {
    for (const operation of ['export_chat', 'export_handoff']) {
      const chatId = fixture.newChatId();
      const run = scriptRunner(fixture, chatId);
      const snapshot = await run([
        `first = ${operation}(limit_bytes=17)`,
        `return [first, ${operation}()]`,
      ].join('\n'));
      expect(snapshot.status).toBe('ok');
      const [first, original] = snapshot.value as [DocumentPage, DocumentPage];
      const total = Buffer.byteLength(original.document);
      expect(original.document).toContain('Synthetic transcript request 1');
      const cursor = firstPageCursor(first, chatId, total);
      expect(snapshot.effects).toEqual([]);

      const marker = 'Synthetic postcursorappend';
      const turn = await fixture.client.runDirectChat({
        chatId, content: marker, agent: fixture.directAgents.openAi,
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      const resumed = await run([
        `last = ${operation}(cursor=${JSON.stringify(cursor)})`,
        `return [last, ${operation}()["document"]]`,
      ].join('\n'));
      expect(resumed.status).toBe('ok');
      const [last, current] = resumed.value as [DocumentPage, string];
      expect(resumed.effects).toEqual([]);
      expect(current).toContain(marker);
      expect(last.document).not.toContain(marker);
      expect(last).toEqual({ chat_id: chatId, total_bytes: total, document: original.document.slice(first.document.length) });
      expect(first.document + last.document).toBe(original.document);
    }
  }, { prepareControllerWorkspace });
}, 120_000);

test('Python start_chat copies prior history and keeps child work out of the parent', async () => {
  await withIntegrationFixture('script-copy-history', async fixture => {
    const { client } = fixture;
    const parent = fixture.newChatId();
    const run = scriptRunner(fixture, parent);
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    await setExecutorScriptRules(fixture, { add_row: 'allow' });
    expect(await run('return add_row(body="Synthetic display only")')).toMatchObject({ status: 'ok' });
    const cursor = client.markEvents();
    const prompt = 'Synthetic child-only work';
    const result = await run(`return start_chat(prompt="${prompt}", copy_history=True)`);
    expect(result.status).toBe('ok');
    const { chat_id: child, turn_id: turn } = result.value as { chat_id: string, turn_id: string };
    expect(typeof child).toBe('string');
    expect(typeof turn).toBe('string');
    expect(child).not.toBe(parent);
    expect((await client.waitForTurnTerminal(child, turn, { afterIndex: cursor })).type).toBe('agent-run-finished');
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    const source = (await client.getMessages(parent)).messages.map(entry => entry.message);
    const copied = (await client.getMessages(child)).messages.map(entry => entry.message);
    const display = expect.objectContaining({ type: 'cli-row', content: 'Synthetic display only' });
    const childPrompt = expect.objectContaining({ type: 'user-message', content: prompt });
    const later = expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 4' });
    expect(source).toContainEqual(display);
    expect(source).toContainEqual(later);
    expect(source).not.toContainEqual(childPrompt);
    expect(copied).toContainEqual(expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 1' }));
    expect(copied).toContainEqual(expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 3' }));
    expect(copied).toContainEqual(childPrompt);
    expect(copied).not.toContainEqual(display);
    expect(copied).not.toContainEqual(later);
  }, { prepareControllerWorkspace });
}, 60_000);

test('Python fork requires both grants and preserves history', async () => {
  await withIntegrationFixture('script-fork', async fixture => {
    const { client } = fixture;
    const history = 'Synthetic fork history';
    const source = await seedChat(fixture, history);
    const emitter = fixture.newChatId();
    const run = scriptRunner(fixture, emitter);
    const fork = `return fork_chat(chat_id="${source}", allow_handoff_fork=True)`;
    await setExecutorScriptRules(fixture, { fork_chat: 'deny' });
    expect(await run(fork)).toMatchObject(denied);
    await setExecutorScriptRules(fixture, { fork_chat: 'allow', copy_history: 'deny' });
    expect(await run(fork)).toMatchObject(denied);
    await setExecutorScriptRules(fixture, { fork_chat: 'allow', copy_history: 'allow' });
    const { openAi } = fixture.fakeProviders;
    const priorRequests = new Set(openAi.requests().map(request => request.id));
    const beforeFork = client.markEvents();
    const result = await run(fork);
    expect(result.status).toBe('ok');
    const { chat_id: forkId } = result.value as { chat_id: string };
    expect(typeof forkId).toBe('string');
    expect(result.effects).toEqual([{ kind: 'workspace', operation: 'fork_chat', callIndex: 0, status: 'accepted' }]);
    expect([source, emitter]).not.toContain(forkId);
    const { sessions } = await client.listChats();
    expect(sessions.map(chat => chat.id).sort()).toEqual([source, emitter, forkId].sort());
    expect(sessions.find(chat => chat.id === forkId)).toMatchObject({ isProcessing: false });
    expect((await client.getExecutionControl(forkId)).queue).toMatchObject({
      entries: [], steeringEntryId: null, recentlyDispatched: [],
    });
    expect((await client.getMessages(forkId)).messages.some(({ message }) =>
      message.type === 'user-message' && message.content === history)).toBe(true);
    expect(openAi.requests().some(request =>
      !priorRequests.has(request.id) && JSON.stringify(request.body.messages).includes(history))).toBe(false);
    expect(client.eventsSince(beforeFork).filter(event =>
      ((event.type === 'chat-processing-updated' && event.phase !== null)
        || event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
      && event.chatId === forkId)).toEqual([]);

    await setExecutorScriptRules(fixture, { fork_chat: 'allow', copy_history: 'allow', manage_chats: 'allow' });
    const pinned = await run([
      `child = fork_chat(chat_id="${source}", allow_handoff_fork=True)`,
      'pin_chat(chat_id=child["chat_id"])',
      'return child',
    ].join('\n'));
    expect(pinned).toMatchObject({
      status: 'ok',
      effects: [
        { kind: 'workspace', operation: 'fork_chat', callIndex: 0, status: 'accepted' },
        { kind: 'workspace', operation: 'pin_chat', callIndex: 1, status: 'accepted' },
      ],
    });
    const pinnedId = (pinned.value as { chat_id: string }).chat_id;
    expect((await client.listChats()).sessions.find(chat => chat.id === pinnedId)).toMatchObject({ isPinned: true });
  }, { prepareControllerWorkspace });
}, 120_000);

for (const executionBackend of remoteBackendsForTrace()) {
  test(`Script scope separates known targets from list and search results (${executionBackend})`, async () => {
    await withIntegrationFixture('script-executor-scope', async fixture => {
      const { client, garcon } = fixture;
      const local = await GarconTestClient.connect(garcon.baseUrl, { authToken: garcon.authToken, executorId: 'local' });
      try {
        const provider = await local.createOpenAiProvider(fixture.fakeProviders.openAi.baseUrl);
        const target = fixture.newChatId();
        const turn = await local.startDirectChat({
          chatId: target, projectPath: fixture.dirs.project, content: 'Synthetic local scopemarker',
          agent: { ...fixture.directAgents.openAi, provider },
        });
        expect((await local.waitForTurnTerminal(target, turn.turnId)).type).toBe('agent-run-finished');
        const origin = await seedChat(fixture, 'Synthetic remote scopemarker');
        await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
        await client.waitForChatSearch({ query: 'scopemarker' }, result => result.results.length === 2);
        const emitter = fixture.newChatId();
        const run = scriptRunner(fixture, emitter);
        const pin = `return pin_chat(chat_id="${target}")`;
        const before = (await local.getMessages(target)).messages;
        await setExecutorScriptRules(fixture, {
          stop_chat: 'allow', send_message: 'allow', delete_chat: 'allow', manage_chats: 'allow',
        }, 'this-executor');
        for (const source of [
          `return stop_chat("${target}")`,
          `return send_message("${target}", "Synthetic blocked message")`,
          `return delete_chat("${target}")`,
          pin,
        ]) {
          const result = await run(source);
          expect(result).toMatchObject(denied);
          const { messages } = await client.getMessages(emitter);
          const matches = messages.flatMap(({ message }) => {
            if (message.type !== 'tool-result') return [];
            const content = parseGarconScriptResultContent(message.content);
            return content && content.requestViewId === result.requestViewId
              && content.requestOrdinal === result.requestOrdinal ? [content] : [];
          });
          expect(matches).toEqual([expect.objectContaining({ denialCause: 'executor-limit' })]);
        }
        const targetSession = async () => (await local.listChats()).sessions.find(chat => chat.id === target);
        expect(await targetSession()).toMatchObject({ isPinned: false, isProcessing: false });
        expect((await local.getMessages(target)).messages).toEqual(before);
        const read = `return read_chat("${target}")["chat_id"]`;
        for (const scope of ['this-executor', 'direct', 'all-executors'] as const) {
          await setExecutorScriptRules(fixture, { list_chats: 'allow', search_transcripts: 'allow', read_chat: 'allow' }, scope);
          expect(await run(read)).toMatchObject(scope === 'this-executor' ? denied : { status: 'ok', value: target });
          if (scope === 'direct') {
            expect(await run(pin)).toMatchObject({
              status: 'ok',
              effects: [{ kind: 'workspace', operation: 'pin_chat', callIndex: 0, status: 'accepted' }],
            });
            expect(await targetSession()).toMatchObject({ isPinned: true });
          }
          const ids = scope === 'all-executors' ? [origin, target] : [origin];
          const results = await run([
            `listed = list_chats(filter="id:${target}")["items"]`,
            'hits = search_transcripts("scope" + "marker")["results"]',
            'return [[item["chat_id"] for item in listed], [hit["chat_id"] for hit in hits]]',
          ].join('\n'));
          expect(results.status).toBe('ok');
          const [listed, hits] = results.value as [string[], string[]];
          expect(listed).toEqual(scope === 'all-executors' ? [target] : []);
          expect(hits.sort()).toEqual(ids.sort());
        }
        await setExecutorScriptRules(fixture, { read_chat: 'deny' });
        expect(await run(read)).toMatchObject(denied);
      } finally {
        await local.close();
      }
    }, { executionBackend });
  }, 120_000);
}
