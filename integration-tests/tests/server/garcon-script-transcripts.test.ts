import type { ChatDetailsResponse } from '../../../contract/chat-details.js';
import { appendFile, readFile, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { ErrorMessage, TranscriptNoticeMessage, parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { expect, test } from 'bun:test';
import { acceptedEffectTurnId, directScriptRunner, runAfterScript, setExecutorScriptRules, prepareScriptWorkspace } from '../../support/garcon-script.js';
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
  read_chats: 'allow',
  manage_chats: 'allow', fork_chat: 'allow',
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

test('script receipts and failure messages stay in the interactive history', async () => {
  await withIntegrationFixture('script-private-results', async fixture => {
    const chatId = fixture.newChatId();
    const run = scriptRunner(fixture, chatId);
    const secret = 'Synthetic private reason';
    const source = 'add_row("Synthetic row")\nfail("Synthetic private " + "reason")';
    expect(await run(source)).toMatchObject({ status: 'error', error: { message: secret } });
    const rows = (await fixture.client.getMessages(chatId)).messages;
    const result = rows.find(({ message }) => message.type === 'tool-result')?.message;
    if (result?.type !== 'tool-result') throw new Error('Missing script result');
    expect(parseGarconScriptResultContent(result.content)).toMatchObject({
      message: secret, effects: [{ status: 'accepted', operation: 'add_row' }],
    });
    const window = await fixture.client.post('/api/v1/chats/read-window', {
      chatId, limit: 100, includedCategories: ['tool-results'],
    });
    const redacted = JSON.stringify(window);
    expect(redacted).toContain('garcon-script-result');
    expect(redacted).not.toContain(secret);
    expect(redacted).not.toContain('"effects"');
    for (const operation of ['export_chat', 'export_handoff']) {
      const report = await run(`return ${operation}(chat_id="${chatId}")["document"]`);
      expect(report.status).toBe('ok');
      expect(report.value).not.toContain(secret);
      expect(report.value).not.toContain('add_row');
    }
  }, { prepareControllerWorkspace });
});

test('Python transcript filters, search order and paged projections', async () => {
  await withIntegrationFixture('script-transcripts', async fixture => {
    const { client } = fixture;
    const disabledChat = fixture.newChatId();
    const disabledRun = scriptRunner(fixture, disabledChat);
    const disabled = await disabledRun('return search_transcripts("synthetic")') as { status: string; error?: { code: string; function: string; message: string } };
    expect(disabled).toMatchObject({
      status: 'error',
      error: { code: 'TRANSCRIPT_SEARCH_DISABLED', function: 'search_transcripts' },
    });
    expect(disabled.error?.message).toContain('Transcript search');
    expect(disabled.error?.message).toContain('Settings > General');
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
        `${sort} = search_transcripts(query, sort="${sort}")["items"]`),
      'return [[r[0]["chat_id"], r[1]["chat_id"]] for r in [created, activity, relevance]]',
    ].join('\n'));
    expect(search).toMatchObject({
      status: 'ok', effects: [], value: [[newer, source], [source, newer], ranked.results.map(hit => hit.chatId)],
    });
    const searchShape = await run('return search_transcripts("transcriptmarker", limit=1)') as { value: Record<string, unknown> & { items: Array<{ chat_id: string }>; total: number; next_offset?: number } };
    expect(searchShape.value.items).toHaveLength(1);
    expect(searchShape.value.total).toBe(2);
    expect(searchShape.value.next_offset).toBe(1);
    for (const key of ['query', 'index', 'removed_stale_result_count']) expect(searchShape.value).toHaveProperty(key);
    for (const absent of ['results', 'page', 'has_more', 'offset', 'limit']) expect(searchShape.value).not.toHaveProperty(absent);

    const targetSessionId = (await client.get<{ agentSessionId: string | null }>(`/api/v1/chats/details?chatId=${source}`)).agentSessionId;
    expect(typeof targetSessionId).toBe('string');
    for (const filter of [
      `session:${targetSessionId}`,
      `session:"${targetSessionId}"`,
      `session:${targetSessionId} id:${source}`,
    ]) {
      const found = await run(`return search_transcripts("transcriptmarker", filter=${JSON.stringify(filter)})`) as { status: string; value: { items: Array<{ chat_id: string }>; total: number } };
      expect(found.status).toBe('ok');
      expect(found.value.items.map(item => item.chat_id)).toEqual([source]);
      expect(found.value.total).toBe(1);
    }
    for (const filter of [`session:${targetSessionId} title:no-such-title`, 'session:missing-session-id']) {
      const found = await run(`return search_transcripts("transcriptmarker", filter=${JSON.stringify(filter)})`) as { status: string; value: { items: unknown[]; total: number; next_offset?: number } };
      expect(found.status).toBe('ok');
      expect(found.value.items).toEqual([]);
      expect(found.value.total).toBe(0);
      expect(found.value.next_offset).toBeUndefined();
    }

    expect(await run(`return add_chat_row(chat_id="${source}", body="Synthetic diagnostic")`))
      .toMatchObject({ status: 'ok', value: { chat_id: source, duplicate: false } });
    await setExecutorScriptRules(fixture, { read_chats: 'deny' });
    expect(await run(`return read_chat("${source}", include=["diagnostics"])`)).toMatchObject(denied);
    expect(await run(`return read_chat("${source}")["chat_id"]`)).toMatchObject(denied);
    await setExecutorScriptRules(fixture, { read_chats: 'allow' });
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

    const tools = await run([
      `rows = read_chat("${disabledChat}", include=["tools"])["messages"]`,
      'calls = [r["message"] for r in rows if r["message"]["type"] == "tool-use"]',
      'results = [r["message"] for r in rows if r["message"]["type"] == "tool-result"]',
      'call = calls[0]',
      'return [call["tool"], call["input"]["kind"], call["tool_id"] == results[0]["tool_id"], results[0]["is_error"]]',
    ].join('\n'));
    expect(tools).toMatchObject({ status: 'ok', value: ['garcon-script', 'ordinary', true, true] });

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
      const exported = await run(`return ${operation}(${options}, to_file=True)`);
      expect(exported).toMatchObject({ status: 'ok', value: { chat_id: source, total_bytes: total } });
      const file = exported.value as { path: string; expires_at: string };
      expect(await readFile(file.path, 'utf8')).toBe(whole.document);
      expect(file.expires_at).toBe(new Date(Math.floor((await stat(file.path)).mtimeMs) + 86_400_000).toISOString());
      for (const argument of ['cursor="bad"', 'limit_bytes=17']) {
        expect(await run(`return ${operation}(${options}, to_file=True, ${argument})`))
          .toMatchObject({ status: 'error', error: { phase: 'host', code: 'INVALID_ARGUMENT' } });
      }
      expect(result.effects).toEqual([]);
      expect(last).toEqual({ chat_id: source, total_bytes: total, document: whole.document.slice(first.document.length) });
      expect(whole).toEqual({ chat_id: source, total_bytes: total, document: first.document + last.document });
    }
    await setExecutorScriptRules(fixture, { read_chats: 'deny' });
    for (const name of ['export_chat', 'export_handoff']) {
      expect(await run(`return ${name}(chat_id="${source}")`)).toMatchObject(denied);
    }
  }, { prepareControllerWorkspace });
}, 120_000);

test('script read_chat includes error rows and received chat messages by default and by ordinal', async () => {
  await withIntegrationFixture('script-error-rows', async fixture => {
    const { client, directAgents } = fixture;
    const target = fixture.newChatId();
    const started = await client.startDirectChat({
      chatId: target, content: 'Synthetic transcript failure', projectPath: fixture.executionDirs.project, agent: directAgents.openAi,
    });
    expect((await client.waitForTurnTerminal(target, started.turnId)).type).toBe('agent-run-finished');
    const failure = 'Synthetic provider failure';
    const assignment = 'Synthetic new assignment without an answer';
    const sender = fixture.newChatId();
    const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
    try {
      const view = store.currentView(target);
      if (!view) throw new Error('Missing error transcript view');
      store.append(target, view.viewId, [
        {
          kind: 'provider-row', at: '2026-01-01T00:00:00.000Z',
          message: new ErrorMessage('2026-01-01T00:00:00.000Z', failure),
        },
        {
          kind: 'provider-row', at: '2026-01-01T00:00:01.000Z',
          message: new TranscriptNoticeMessage('2026-01-01T00:00:01.000Z', assignment, {
            type: 'inter-agent-message-received', fromChatId: sender,
          }),
        },
      ]);
    } finally {
      store.close();
    }
    await fixture.restartGarcon();
    const run = scriptRunner(fixture, fixture.newChatId());
    const latestResult = await run(`return read_chat("${target}", limit=3, text_limit=200)`);
    expect(latestResult).toMatchObject({ status: 'ok', effects: [] });
    const latest = (latestResult.value as { messages: Array<{ ordinal: number; message: { type: string; content: string } }> }).messages;
    const error = latest.find(({ message }) => message.type === 'error' && message.content.includes(failure));
    if (!error) throw new Error('Missing provider error in default script read');
    const received = latest.find(({ message }) => message.type === 'transcript-notice' && message.content === assignment);
    if (!received) throw new Error('Missing received assignment in default script read');

    const anchoredResult = await run([
      `anchored = read_chat("${target}", ordinal=${error.ordinal}, text_limit=200)`,
      `received = read_chat("${target}", ordinal=${received.ordinal}, text_limit=200)`,
      `with_tools = read_chat("${target}", include=["tools"], text_limit=200)`,
      'return [anchored["messages"], received["messages"], with_tools["messages"]]',
    ].join('\n'));
    expect(anchoredResult).toMatchObject({ status: 'ok', effects: [] });
    const [anchored, receivedRows, withTools] = anchoredResult.value as Array<Array<{ ordinal: number; message: { type: string } }>>;
    const expected = expect.objectContaining({
      ordinal: error.ordinal,
      message: expect.objectContaining({ type: 'error', content: expect.stringContaining(failure) }),
    });
    expect(anchored).toContainEqual(expected);
    expect(receivedRows).toEqual([expect.objectContaining({
      ordinal: received.ordinal,
      message: expect.objectContaining({
        type: 'transcript-notice', content: assignment,
        detail: { type: 'inter-agent-message-received', from_chat_id: sender },
      }),
    })]);
    expect(withTools).toContainEqual(expected);
  }, { prepareControllerWorkspace });
}, 60_000);

test('A script exports a complete multi-piece transcript on its executor', async () => {
  await withIntegrationFixture('script-large-export', async fixture => {
    const chatId = await seedChat(fixture, 'Synthetic large export');
    const details = await fixture.client.get<ChatDetailsResponse>(`/api/v1/chats/details?chatId=${chatId}`);
    if (details.transcriptSource?.kind !== 'filesystem-path') throw new Error('Missing Direct history');
    const content = 'Synthetic café 🌍 '.repeat(4096);
    const rows = Array.from({ length: 32 }, (_, turn) => {
      const runId = `export-${turn}`;
      const at = new Date(Date.UTC(2026, 0, 1) + turn * 1000).toISOString();
      return [
        JSON.stringify({ type: 'user', at, runId, content, attachments: [] }),
        JSON.stringify({ type: 'assistant', at, runId, content: content + `end-${turn}`, checkpoint: null }),
      ].join('\n');
    });
    await appendFile(details.transcriptSource.value, rows.join('\n') + '\n');
    await fixture.client.reloadChat(chatId);
    const run = scriptRunner(fixture, fixture.newChatId());
    const result = await run(`return export_chat(chat_id="${chatId}", format="xml", to_file=True)`);
    expect(result.status).toBe('ok');
    const file = result.value as { path: string; total_bytes: number };
    expect(file.total_bytes).toBeGreaterThan(4 * 1024 * 1024);
    expect(file.path.endsWith('.xml')).toBe(true);
    const bytes = await readFile(file.path);
    expect(bytes.length).toBe(file.total_bytes);
    expect(bytes.toString()).toContain('end-31');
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

test('Python start_child_chat copies prior history and keeps child work out of the parent', async () => {
  await withIntegrationFixture('script-copy-history', async fixture => {
    const { client } = fixture;
    const parent = fixture.newChatId();
    const run = scriptRunner(fixture, parent);
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    const content = '<garcon-message name="Review">\nSynthetic imported reply\n</garcon-message>';
    const received = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
    const delivery = await runAfterScript(client, client.directRunRequest({
      chatId: parent, content, agent: fixture.directAgents.openAi,
    }));
    await received.received;
    received.releaseText('Acknowledged');
    await client.waitForTurnTerminal(parent, delivery.turnId);
    await client.reloadChat(parent);
    expect(await run('return add_row(body="Synthetic display only")')).toMatchObject({ status: 'ok' });
    await setExecutorScriptRules(fixture, { fork_chat: 'deny' });
    expect(await run('return start_child_chat(prompt="Blocked copy", copy_history=True)')).toMatchObject(denied);
    await setExecutorScriptRules(fixture, { fork_chat: 'allow' });
    const cursor = client.markEvents();
    const prompt = 'Synthetic child-only work';
    const result = await run(`return start_child_chat(prompt="${prompt}", copy_history=True)`);
    expect(result.status).toBe('ok');
    const { chat_id: child } = result.value as { chat_id: string };
    expect(result.value).not.toHaveProperty('turn_id');
    const turn = acceptedEffectTurnId(result);
    expect(typeof child).toBe('string');
    expect(typeof turn).toBe('string');
    expect(child).not.toBe(parent);
    expect((await client.waitForTurnTerminal(child, turn, { afterIndex: cursor })).type).toBe('agent-run-finished');
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    const source = (await client.getMessages(parent)).messages.map(entry => entry.message);
    const copied = (await client.getMessages(child)).messages.map(entry => entry.message);
    const display = expect.objectContaining({ type: 'cli-row', content: 'Synthetic display only' });
    const childPrompt = expect.objectContaining({ type: 'user-message', content: prompt });
    const later = expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 5' });
    expect(source).toContainEqual(display);
    expect(source).toContainEqual(later);
    expect(source).not.toContainEqual(childPrompt);
    expect(copied).toContainEqual(expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 1' }));
    expect(copied).toContainEqual(expect.objectContaining({ type: 'user-message', content: 'Synthetic transcript request 4' }));
    expect(copied).toContainEqual(childPrompt);
    expect(copied).not.toContainEqual(display);
    expect(copied).not.toContainEqual(later);
    const receipt = expect.objectContaining({ type: 'transcript-notice', content: 'Synthetic imported reply' });
    expect(source).toContainEqual(receipt);
    expect(copied).toContainEqual(receipt);
    expect(fixture.fakeProviders.openAi.requests().find(request => request.lastUserText.endsWith(prompt))?.lastUserText)
      .toContain('Synthetic imported reply');
    const switched = await client.handoffDirectChat({
      chatId: parent, content: 'Continue after switch', agent: fixture.directAgents.anthropic,
    });
    await client.waitForTurnTerminal(parent, switched.turnId);
    expect(fixture.fakeProviders.anthropic.requests().at(-1)?.lastUserText).toContain('Synthetic imported reply');
  }, { prepareControllerWorkspace });
}, 60_000);

test('Python fork requires fork_chat and preserves history', async () => {
  await withIntegrationFixture('script-fork', async fixture => {
    const { client } = fixture;
    const history = 'Synthetic fork history';
    const source = await seedChat(fixture, history);
    const emitter = fixture.newChatId();
    const run = scriptRunner(fixture, emitter);
    const fork = `return fork_chat(chat_id="${source}", allow_handoff_fork=True)`;
    await setExecutorScriptRules(fixture, { fork_chat: 'deny' });
    expect(await run(fork)).toMatchObject(denied);
    await setExecutorScriptRules(fixture, { fork_chat: 'allow' });
    expect(await run(`return fork_chat(chat_id="${source}")`)).toMatchObject({
      status: 'error',
      error: { code: 'FORK_REFUSED', message: expect.stringContaining('allow_handoff_fork=True') },
    });
    const { openAi } = fixture.fakeProviders;
    const priorRequests = new Set(openAi.requests().map(request => request.id));
    const beforeFork = client.markEvents();
    const result = await run(fork);
    expect(result.status).toBe('ok');
    const { chat_id: forkId } = result.value as { chat_id: string };
    expect(typeof forkId).toBe('string');
    expect(result.effects).toEqual([{ kind: 'workspace', operation: 'fork_chat', targetId: forkId, callIndex: 0, status: 'accepted' }]);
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

    await setExecutorScriptRules(fixture, { fork_chat: 'allow', manage_chats: 'allow' });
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
          run_child_chats: 'allow', send_message: 'allow', delete_child_chat: 'allow', manage_chats: 'allow',
        }, 'this-executor');
        for (const source of [
          `return stop_child_chat("${target}")`,
          `return send_message("${target}", "Synthetic blocked message")`,
          `return delete_child_chat("${target}")`,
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
        const targetSessionId = (await local.get<{ agentSessionId: string | null }>(`/api/v1/chats/details?chatId=${target}`)).agentSessionId;
        expect(typeof targetSessionId).toBe('string');
        for (const scope of ['this-executor', 'direct', 'all-executors'] as const) {
          await setExecutorScriptRules(fixture, { read_chats: 'allow' }, scope);
          expect(await run(read)).toMatchObject(scope === 'this-executor' ? denied : { status: 'ok', value: target });
          const localSession = JSON.stringify(targetSessionId);
          const listedSession = await run(`return [c["chat_id"] for c in list_chats(filter="session:" + ${localSession})["items"]]`);
          expect(listedSession).toMatchObject({ status: 'ok', value: scope === 'all-executors' ? [target] : [] });
          const searchedSession = await run(`return [h["chat_id"] for h in search_transcripts("scopemarker", filter="session:" + ${localSession})["items"]]`);
          expect(searchedSession).toMatchObject({ status: 'ok', value: scope === 'all-executors' ? [target] : [] });
          expect(await run('return list_agents(executor_id="local", limit=5)')).toMatchObject(
            scope === 'this-executor' ? denied : { status: 'ok', value: { executor_id: 'local' } },
          );
          if (scope === 'direct') {
            const exported = await run(`return export_chat(chat_id="${target}", to_file=True)`);
            expect(exported.status).toBe('ok');
            const { path } = exported.value as { path: string };
            expect(path.startsWith(join(fixture.executionDirs.workspace, 'script-exports', target))).toBe(true);
            expect(await readFile(path, 'utf8')).toContain('Synthetic local scopemarker');
            expect(await run(pin)).toMatchObject({
              status: 'ok',
              effects: [{ kind: 'workspace', operation: 'pin_chat', callIndex: 0, status: 'accepted' }],
            });
            expect(await targetSession()).toMatchObject({ isPinned: true });
          }
          const ids = scope === 'all-executors' ? [origin, target] : [origin];
          const results = await run([
            `listed = list_chats(filter="id:${target}")["items"]`,
            'hits = search_transcripts("scope" + "marker")["items"]',
            'return [[item["chat_id"] for item in listed], [hit["chat_id"] for hit in hits]]',
          ].join('\n'));
          expect(results.status).toBe('ok');
          const [listed, hits] = results.value as [string[], string[]];
          expect(listed).toEqual(scope === 'all-executors' ? [target] : []);
          expect(hits.sort()).toEqual(ids.sort());
        }
        await setExecutorScriptRules(fixture, { read_chats: 'deny' });
        expect(await run(read)).toMatchObject(denied);
      } finally {
        await local.close();
      }
    }, { executionBackend });
  }, 120_000);
}
