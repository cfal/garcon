import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  ChatScriptPolicySnapshot, ExecutorScriptPolicySnapshot, ScriptDefaults, WorkspaceScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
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

async function prepareControllerWorkspace({ workspace }: { workspace: string }) {
  await seedCurrentWorkspace(workspace);
  const scriptDefaults: ScriptDefaults = {
    read_chat: 'allow', read_chat_details: 'allow', search_transcripts: 'allow', export_chat: 'allow',
    add_row_other: 'allow', fork_chat: 'allow', copy_history: 'allow', manage_chats: 'deny',
  };
  await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
    scriptPermissions: {
      scriptsEnabled: true, scriptDefaults, localScriptLimits: { allowWorkspaceReads: false },
      cliDefaults: { rules: {}, scope: 'this-executor' },
    },
  }));
}

async function allowWorkspaceReads({ client }: IntegrationFixture) {
  const scriptLimits = { allowWorkspaceReads: true };
  if (client.executorId === 'local') {
    const route = '/api/v1/script-permissions/workspace';
    const { policyRevision, scriptsEnabled, scriptDefaults, cliDefaults } = await client.get<WorkspaceScriptPolicySnapshot>(route);
    await client.put(route, { policyRevision, scriptsEnabled, scriptDefaults, cliDefaults, localScriptLimits: scriptLimits });
  } else {
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const { policyRevision, cliPermissions, allowExecutorManagement } = await client.get<ExecutorScriptPolicySnapshot>(route);
    await client.put(route, { policyRevision, cliPermissions, allowExecutorManagement, scriptLimits });
  }
}

async function setRules({ client }: IntegrationFixture, chatId: string, rules: ScriptDefaults) {
  const route = '/api/v1/chats/script-permissions';
  const { policyRevision, transcriptViewId, agentOwnershipEpoch } =
    await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
  await client.put(route, {
    chatId, policyRevision, transcriptViewId, agentOwnershipEpoch, scriptPermissions: { mode: 'custom', rules },
  });
}

function scriptRunner(fixture: IntegrationFixture, chatId: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  let sequence = 0;
  return async (source: string) => {
    const content = `Synthetic transcript request ${++sequence}`;
    const initial = openAi.holdNext({ lastUserText: content });
    const reply = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    const input = { chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi };
    const turn = sequence === 1 ? await client.startDirectChat(input) : await client.runDirectChat(input);
    await withTimeout(initial.received, 15_000, () => 'Missing script request');
    expect(initial.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    const received = await withTimeout(reply.received, 15_000, () => `Missing transcript result ${sequence}`);
    const cursor = client.markEvents();
    expect(reply.releaseText('Synthetic result acknowledged.')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(received.lastUserText);
    if (!match) throw new Error('Missing script result envelope');
    return JSON.parse(match[1]) as Record<string, unknown>;
  };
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
    await allowWorkspaceReads(fixture);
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
        `${sort} = search_transcripts(query, {"sort": "${sort}"})["results"]`),
      'return [[r[0]["chat_id"], r[1]["chat_id"]] for r in [created, activity, relevance]]',
    ].join('\n'));
    expect(search).toMatchObject({
      status: 'ok', effects: [], value: [[newer, source], [source, newer], ranked.results.map(hit => hit.chatId)],
    });

    expect(await run(`return add_row({"chat_id":"${source}", "body":"Synthetic diagnostic"})`))
      .toMatchObject({ status: 'ok', value: { chat_id: source, duplicate: false } });
    await setRules(fixture, emitter, { read_chat_details: 'deny' });
    expect(await run(`return read_chat("${source}", {"include":["diagnostics"]})`)).toMatchObject(denied);
    expect(await run(`return read_chat("${source}")["chat_id"]`)).toMatchObject({ status: 'ok', value: source });
    await setRules(fixture, emitter, { read_chat_details: 'allow' });
    const read = await run([
      `plain = read_chat("${source}")`,
      `included = read_chat("${source}", {"include":["diagnostics","tool-calls"]})`,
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
        ? `"chat_id":"${source}", "format":"markdown", "exclude":["diagnostics"]`
        : `"chat_id":"${source}", "context_window_size":8192`;
      const result = await run([
        `first = ${operation}({${options}, "limit_bytes":17})`,
        `last = ${operation}({${options}, "cursor":first["next_cursor"]})`,
        `whole = ${operation}({${options}})`,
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
    await setRules(fixture, emitter, { export_chat: 'deny' });
    for (const name of ['export_chat', 'export_handoff']) {
      expect(await run(`return ${name}({"chat_id":"${source}"})`)).toMatchObject(denied);
    }
  }, { prepareControllerWorkspace });
}, 120_000);

test('Python self-chat cursors preserve the original document across turns', async () => {
  await withIntegrationFixture('script-self-pages', async fixture => {
    await allowWorkspaceReads(fixture);
    for (const operation of ['export_chat', 'export_handoff']) {
      const chatId = fixture.newChatId();
      const run = scriptRunner(fixture, chatId);
      const snapshot = await run([
        `first = ${operation}({"limit_bytes":17})`,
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
        `last = ${operation}({"cursor":${JSON.stringify(cursor)}})`,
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
    await allowWorkspaceReads(fixture);
    const parent = fixture.newChatId();
    const run = scriptRunner(fixture, parent);
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    await setRules(fixture, parent, { add_row: 'allow' });
    expect(await run('return add_row({"body":"Synthetic display only"})')).toMatchObject({ status: 'ok' });
    const cursor = client.markEvents();
    const prompt = 'Synthetic child-only work';
    const result = await run(`return start_chat({"prompt":"${prompt}", "copy_history":True})`);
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
    expect(copied).toContainEqual(childPrompt);
    expect(copied).not.toContainEqual(display);
    expect(copied).not.toContainEqual(later);
  }, { prepareControllerWorkspace });
}, 60_000);

test('Python fork requires workspace access, both grants and a safe source', async () => {
  await withIntegrationFixture('script-fork', async fixture => {
    const { client } = fixture;
    const source = await seedChat(fixture, 'Synthetic fork history');
    const emitter = fixture.newChatId();
    const run = scriptRunner(fixture, emitter);
    const fork = `return fork_chat({"chat_id":"${source}", "allow_handoff_fork":True})`;
    expect(await run(fork)).toMatchObject(denied);
    await allowWorkspaceReads(fixture);
    await setRules(fixture, emitter, { fork_chat: 'deny' });
    expect(await run(fork)).toMatchObject(denied);
    await setRules(fixture, emitter, { copy_history: 'deny' });
    expect(await run(fork)).toMatchObject(denied);
    await setRules(fixture, emitter, { fork_chat: 'allow', copy_history: 'allow' });
    await setRules(fixture, source, { manage_chats: 'allow' });
    expect(await run(fork)).toMatchObject({
      status: 'error', effects: [], error: { phase: 'host', code: 'FORK_REFUSED' },
    });
    expect((await client.listChats()).sessions.map(chat => chat.id).sort()).toEqual([source, emitter].sort());
    await setRules(fixture, source, { manage_chats: 'deny' });
    const result = await run(fork);
    expect(result.status).toBe('ok');
    const { chat_id: forkId } = result.value as { chat_id: string };
    expect(typeof forkId).toBe('string');
    expect(result.effects).toEqual([{ kind: 'workspace', operation: 'fork_chat', callIndex: 0, status: 'accepted' }]);
    expect([source, emitter]).not.toContain(forkId);
    expect((await client.listChats()).sessions.map(chat => chat.id).sort()).toEqual([source, emitter, forkId].sort());
    expect((await client.getMessages(forkId)).messages.some(({ message }) =>
      message.type === 'user-message' && message.content === 'Synthetic fork history')).toBe(true);
  }, { prepareControllerWorkspace });
}, 120_000);
