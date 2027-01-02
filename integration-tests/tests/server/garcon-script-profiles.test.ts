import { expect, test } from 'bun:test';
import type { AgentHandoffCommandResponse } from '../../../contract/chat-command-contracts.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import {
  SCRIPT_PERMISSION_KEYS, cliPreset, scriptPreset,
  type ChatScriptPolicySnapshot, type EffectiveScriptPolicy, type ExecutorScriptPolicySnapshot,
  type ExecutorScriptRules, type ScriptPermissionKey, type ScriptPermissions, type ScriptPermissionValue,
  type ScriptRules, type SetChatScriptPermissionsRequest, type WorkspaceScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import type { ChatScriptPermissionsInvalidatedMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage as ServerWsMessage } from '../../../contract/ws-protocol.js';
import { withTimeout } from '../../support/deferred.js';
import {
  completeScript, directScriptRunner, prepareScriptWorkspace, resultFromModelInput, setExecutorScriptRules,
  waitForApproval, workspacePolicyRequest,
} from '../../support/garcon-script.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';

const workspacePath = '/api/v1/script-permissions/workspace';
const chatPolicyPath = '/api/v1/chats/script-permissions';

type RuleValues = Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>;

function effectivePolicy(rules: RuleValues): EffectiveScriptPolicy {
  return { enabled: true, rules: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map(key => [key, { value: rules[key] ?? 'deny' }])) as EffectiveScriptPolicy['rules'] };
}

const readPolicy = (client: GarconTestClient, chatId: string) =>
  client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?${new URLSearchParams({ chatId })}`);

function chatPolicyRequest(
  snapshot: ChatScriptPolicySnapshot, chatScriptPermissions: ScriptPermissions,
): SetChatScriptPermissionsRequest {
  const { chatId, transcriptViewId, agentOwnershipEpoch, policyRevision } = snapshot;
  return { chatId, transcriptViewId, agentOwnershipEpoch, policyRevision, chatScriptPermissions };
}

async function executorScriptRules(client: GarconTestClient): Promise<ScriptRules> {
  const limit = client.executorId === 'local'
    ? (await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).localScript.limit
    : (await client.get<ExecutorScriptPolicySnapshot>(
      `/api/v1/script-permissions/executors/${client.executorId}`)).script.limit;
  return typeof limit === 'string' ? scriptPreset(limit) : limit.rules;
}

async function startChat(fixture: IntegrationFixture, chatId: string, content: string) {
  const { client, directAgents, executionDirs } = fixture;
  const turn = await client.startDirectChat({
    chatId, content, projectPath: executionDirs.project, agent: directAgents.openAi,
  });
  await client.waitForTurnTerminal(chatId, turn.turnId);
  await client.waitForProcessing(chatId, false);
}

function scriptTurn(fixture: IntegrationFixture, chatId: string, label: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  let sequence = 0;
  return async (source: string) => {
    const content = `Synthetic ${label} ${++sequence}`;
    const request = openAi.holdNext({ lastUserText: content });
    const { turnId } = await client.runDirectChat({ chatId, content, agent: fixture.directAgents.openAi });
    if (!turnId) throw new Error('Expected an originating turn');
    await withTimeout(request.received, 15_000, () => `Missing request for ${content}`);
    return completeScript(fixture, chatId, turnId, request, source);
  };
}

const persistedChoice = (fixture: IntegrationFixture, chatId: string) => waitForPersistedChat({
  directories: fixture.dirs, chatId, select: (chat) => chat.chatScriptPermissions ?? null,
  timeoutMessage: `Chat ${chatId} did not persist its Script choice`,
});

const invalidated = (chatId: string) => (event: ServerWsMessage): event is ChatScriptPermissionsInvalidatedMessage =>
  event.type === 'chat-script-permissions-invalidated' && event.chatId === chatId;

function acceptedTurn(result: Record<string, unknown>) {
  expect(result.status).toBe('ok');
  const turn = result.value as { chat_id: string; turn_id: string };
  expect(typeof turn.chat_id).toBe('string');
  expect(typeof turn.turn_id).toBe('string');
  return turn;
}

test('executor defaults are copied once and stale saves cannot replace live rules', async () => {
  await withIntegrationFixture('script-presets', async fixture => {
    const { client, directAgents, executionDirs, fakeProviders } = fixture;
    const chatId = fixture.newChatId();
    const prompt = 'Synthetic executor policy chat.';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.startDirectChat({
      chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await withTimeout(held.received, 20_000, () => 'The synthetic executor policy chat prompt never reached the model.');
    expect(held.releaseText('Synthetic executor policy reply.')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    const initial = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
    const privileged = { limit: 'privileged', scope: 'this-executor' } as const;
    expect(initial.localScript).toEqual(privileged);
    expect(initial.initialScript).toEqual(privileged);
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const worker = client.executorId === 'local' ? null : await client.get<ExecutorScriptPolicySnapshot>(route);
    const initialScript: ExecutorScriptRules = {
      scope: 'all-executors', limit: 'read-only',
    };
    const request = {
      ...workspacePolicyRequest(initial),
      localScript: { scope: 'direct', limit: 'off' },
      initialScript,
      initialCli: { scope: 'this-executor', rules: cliPreset('read-only') },
    } as const;
    const saved = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, request);
    expect(saved).toEqual({ ...request, policyRevision: expect.any(String) });
    expect(await rejectionOf(client.put(workspacePath, initial))).toMatchObject({ status: 409 });
    expect(await client.get(workspacePath)).toEqual(saved);
    if (worker) expect(await client.get(route)).toEqual(worker);
    const created = await client.post<{ id: string }>('/api/v1/executors', {
      label: 'Synthetic copied defaults', direction: 'executor-connects',
    });
    const createdPath = `/api/v1/script-permissions/executors/${created.id}`;
    const copied = await client.get<ExecutorScriptPolicySnapshot>(createdPath);
    expect(copied.script).toEqual(request.initialScript);
    expect(copied.effectiveCliPermissions).toEqual({ ...request.initialCli, allowsManagement: false });
    await client.put(workspacePath, {
      ...workspacePolicyRequest(saved), initialScript: initial.initialScript, initialCli: initial.initialCli,
    });
    expect(await client.get(createdPath)).toEqual(copied);
    const chat = await client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?chatId=${chatId}`);
    expect(chat.effective.enabled).toBe(worker !== null);
    expect(chat).not.toHaveProperty('scriptPermissions');
    expect(chat.chatScriptPermissions).toEqual('executor');
    expect(chat.ceiling).toEqual(chat.effective);
  });
}, 60_000);

test('a chat Script choice narrows live executor rules until the chat follows its executor again', async () => {
  await withIntegrationFixture('chat-script-choice', async fixture => {
    const { client } = fixture;
    const executorRules = await executorScriptRules(client);
    const chatId = fixture.newChatId();
    const target = fixture.newChatId();
    for (const id of [chatId, target]) await startChat(fixture, id, 'Synthetic choice context');
    const run = scriptTurn(fixture, chatId, 'chat choice');
    const readTarget = `return read_chat("${target}", limit=5)["chat_id"]`;
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: chatId });
    const inherited = await readPolicy(client, chatId);
    expect(inherited.chatScriptPermissions).toEqual('executor');
    expect(inherited.ceiling).toEqual(effectivePolicy(executorRules));
    expect(inherited.effective).toEqual(inherited.ceiling);

    const narrow: ScriptPermissions = { rules: { read_chats: 'deny' } };
    const cursor = client.markEvents();
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(inherited, narrow));
    const narrowed = effectivePolicy({});
    expect(saved).toMatchObject({ chatScriptPermissions: narrow, effective: narrowed });
    expect(saved.ceiling).toEqual(inherited.ceiling);
    expect(saved.policyRevision).not.toBe(inherited.policyRevision);
    await client.waitForEvent(invalidated(chatId), 'the chat Script invalidation', { afterIndex: cursor });
    expect(client.eventsSince(cursor).filter(invalidated(chatId)).map((event) => event.chatId)).toEqual([chatId]);
    expect(await run(readTarget)).toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
    const stored = (await client.getMessages(chatId)).messages.flatMap(({ message }) =>
      message.type !== 'tool-result' ? [] : [parseGarconScriptResultContent(message.content)]);
    expect(stored.at(-1)).toMatchObject({ status: 'error', code: 'PERMISSION_DENIED', denialCause: 'rule' });
    expect(await persistedChoice(fixture, chatId)).toEqual(narrow);

    await setExecutorScriptRules(fixture, { read_chats: 'allow' });
    const loosened = await readPolicy(client, chatId);
    expect(loosened.chatScriptPermissions).toEqual(narrow);
    expect(loosened.ceiling).toEqual(effectivePolicy({ ...executorRules, read_chats: 'allow' }));
    expect(loosened.effective).toEqual(narrowed);
    expect((await readPolicy(client, target)).effective).toEqual(loosened.ceiling);

    await fixture.restartGarcon();
    expect(await readPolicy(fixture.client, chatId)).toMatchObject({ chatScriptPermissions: narrow, effective: narrowed });
    const followed = await fixture.client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(
      await readPolicy(fixture.client, chatId), 'executor'));
    expect(followed.chatScriptPermissions).toEqual('executor');
    expect(followed.ceiling).toEqual(loosened.ceiling);
    expect(followed.effective).toEqual(loosened.ceiling);
    expect(await waitForPersistedChat({
      directories: fixture.dirs, chatId, select: (chat) => (Object.hasOwn(chat, 'chatScriptPermissions') ? null : chat),
      timeoutMessage: 'The inherited Script choice stayed in chats.json',
    })).not.toHaveProperty('chatScriptPermissions');
    expect(await scriptTurn(fixture, chatId, 'inherited again')(readTarget)).toMatchObject({ status: 'ok', value: target });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'ask' }) });
}, 120_000);

test('narrowing a chat Script choice retires its pending approval', async () => {
  await withIntegrationFixture('chat-script-choice-approval', async fixture => {
    const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
    const chatId = fixture.newChatId();
    const target = fixture.newChatId();
    await startChat(fixture, target, 'Synthetic approval target');
    const prompt = 'Synthetic read awaiting approval';
    const request = openAi.holdNext({ lastUserText: prompt });
    const started = await client.startDirectChat({
      chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await withTimeout(request.received, 15_000, () => 'The synthetic approval prompt never reached the model.');
    expect(request.releaseText(`<garcon-script>return read_chat("${target}", limit=5)["chat_id"]</garcon-script>`)).toBe(true);
    const pending = await waitForApproval(() => readPolicy(client, chatId));
    await client.waitForTurnTerminal(chatId, started.turnId);
    const narrow: ScriptPermissions = { rules: { read_chats: 'deny' } };
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, chatId), narrow));
    expect(saved).toMatchObject({ chatScriptPermissions: narrow, approval: null, sessionGrants: [] });
    expect(await rejectionOf(client.post(`${chatPolicyPath}/decision`, {
      chatId, approvalId: pending.approvalId, decision: 'allow-once',
    }))).toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } });
    expect(await readPolicy(client, chatId)).toMatchObject({ approval: null, sessionGrants: [] });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'ask' }) });
}, 60_000);

const scriptResultInputs = (fixture: IntegrationFixture) =>
  fixture.fakeProviders.openAi.requests()
    .map((request) => request.lastUserText)
    .filter((text) => text.startsWith('<garcon-script-result>'));

async function rowBodies(client: GarconTestClient, chatId: string) {
  return (await client.getMessages(chatId)).messages
    .flatMap(({ message }) => (message.type === 'cli-row' ? [message.content] : []));
}

async function storedScriptResults(client: GarconTestClient, chatId: string) {
  return (await client.getMessages(chatId)).messages
    .flatMap(({ message }) =>
      message.type === 'tool-result' ? [parseGarconScriptResultContent(message.content)] : [])
    .filter((result) => result !== null);
}

async function chatRowApproval(client: GarconTestClient, chatId: string, afterApprovalId?: string, timeoutMs?: number) {
  const pending = await waitForApproval(async () => {
    const snapshot = await readPolicy(client, chatId);
    return {
      ...snapshot,
      approval: snapshot.approval && snapshot.approval.approvalId !== afterApprovalId ? snapshot.approval : null,
    };
  }, timeoutMs);
  expect(pending.operation.summary).toBe('Append a display-only transcript row');
  return pending;
}

async function beginScript(fixture: IntegrationFixture, chatId: string, prompt: string, source: string) {
  const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
  const request = openAi.holdNext({ lastUserText: prompt });
  const turn = await client.startDirectChat({
    chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
  });
  await withTimeout(request.received, 15_000, () => `Missing model request for ${prompt}`);
  expect(request.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
}

async function saveChatChoice(fixture: IntegrationFixture, chatId: string, chatScriptPermissions: ScriptPermissions) {
  const saved = await fixture.client.put<ChatScriptPolicySnapshot>(
    chatPolicyPath, chatPolicyRequest(await readPolicy(fixture.client, chatId), chatScriptPermissions),
  );
  expect(saved.chatScriptPermissions).toEqual(chatScriptPermissions);
  return saved;
}

async function waitForChatAndScriptIdle(client: GarconTestClient, chatId: string) {
  await waitForStableState(
    `script and chat ${chatId} to become idle`,
    async () => {
      const [snapshot, policy] = await Promise.all([client.getChatSnapshot(chatId), readPolicy(client, chatId)]);
      return snapshot.processingPhase === null && policy.activities.length === 0 && policy.approval === null;
    },
    (idle) => idle,
    { timeoutMs: 15_000, intervalMs: 25 },
  );
}

test('archiving the requesting chat closes its card and releases the script', async () => {
  await withIntegrationFixture('script-archive-card', async fixture => {
    const { client } = fixture;
    const target = fixture.newChatId();
    await startChat(fixture, target, 'Synthetic target');
    const chatId = fixture.newChatId();
    await beginScript(fixture, chatId, 'Synthetic request', `add_chat_row(chat_id="${target}", body="Skipped", idempotency_key="archive")`);
    const card = await chatRowApproval(client, chatId);
    await client.put('/api/v1/chats/archive', { chatId, isArchived: true });
    expect((await readPolicy(client, chatId)).approval).toBeNull();
    expect(await rejectionOf(client.post(`${chatPolicyPath}/decision`, {
      chatId, approvalId: card.approvalId, decision: 'allow-once',
    }))).toMatchObject({ status: 409 });
    await client.put('/api/v1/chats/archive', { chatId, isArchived: false });
    await waitForChatAndScriptIdle(client, chatId);
    expect(await rowBodies(client, target)).toEqual([]);
    expect(await scriptTurn(fixture, chatId, 'After archive')('return 1')).toMatchObject({ status: 'ok', value: 1 });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 60_000);

test('approval at call 60 resumes once and all 64 effects survive a restart', async () => {
  await withIntegrationFixture('script-call-budget', async fixture => {
    const { client } = fixture;
    const target = fixture.newChatId();
    await startChat(fixture, target, 'Synthetic approval target');
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'call budget');
    const source = [
      'for i in range(64):',
      '    if i == 59:',
      '        add_chat_row(chat_id="' + target + '", body="Approved")',
      '    else:',
      '        add_row(str(i))',
      'return i',
    ].join('\n');
    const rows = Array.from({ length: 64 }, (_, index) => String(index));
    const result = await run(source, async () => {
      const { approvalId } = await chatRowApproval(client, chatId, undefined, 30_000);
      expect(await rowBodies(client, chatId)).toEqual(rows.slice(0, 59));
      await client.post(`${chatPolicyPath}/decision`, { chatId, approvalId, decision: 'allow-once' });
    });
    expect(result).toMatchObject({ status: 'ok', value: 63 });
    expect(result.effects).toHaveLength(64);
    expect(result.effects).toMatchObject(rows.map((_, callIndex) => ({
      kind: 'workspace', operation: callIndex === 59 ? 'add_chat_row' : 'add_row', callIndex, status: 'accepted',
    })));
    const ownRows = rows.filter(index => index !== '59');
    expect(await rowBodies(client, target)).toEqual(['Approved']);
    expect(await rowBodies(client, chatId)).toEqual(ownRows);
    const overflow = await run([
      'for i in range(63): chat_id()',
      'add_row("Last permitted")',
      'add_row("Over budget")',
    ].join('\n'));
    expect(overflow).toMatchObject({
      status: 'error', error: { message: 'A script can make at most 64 calls. Split the work into several blocks.' },
      effects: [{ callIndex: 63, status: 'accepted' }],
    });
    await fixture.restartGarcon();
    expect(await rowBodies(fixture.client, target)).toEqual(['Approved']);
    expect(await rowBodies(fixture.client, chatId)).toEqual([...ownRows, 'Last permitted']);
    expect(await storedScriptResults(fixture.client, chatId)).toMatchObject([
      { status: 'ok', effectCount: 64 },
      { status: 'error', effectCount: 1 },
    ]);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 60_000);

test('a second script gets BUSY while a card waits and the next runs after its decision', async () => {
  await withIntegrationFixture('script-one-open-card', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    for (const decision of ['allow-once', 'deny'] as const) {
      const target = fixture.newChatId();
      await startChat(fixture, target, 'Synthetic target');
      const chatId = fixture.newChatId();
      const body = `Synthetic approved row ${decision}`;
      await beginScript(fixture, chatId, `Synthetic request ${decision}`,
        `return add_chat_row(chat_id="${target}", body="${body}", idempotency_key="one-open-${decision}")`);
      const card = await chatRowApproval(client, chatId);
      expect(await scriptTurn(fixture, chatId, `overlap ${decision}`)('return 99')).toMatchObject({
        status: 'error',
        error: {
          code: 'BUSY',
          phase: 'host',
          message: 'This garcon-script was ignored. An earlier garcon-script in this chat has a pending approval request: "Append a display-only transcript row". Do not send any more garcon-scripts until the user has resolved that request. Tell the user that it is waiting for them. The result of the earlier script will arrive by itself.',
        },
      });
      expect(await rowBodies(client, target)).toEqual([]);
      expect((await readPolicy(client, chatId)).approval?.approvalId).toBe(card.approvalId);

      const firstResult = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      await client.post(`${chatPolicyPath}/decision`, { chatId, approvalId: card.approvalId, decision });
      const received = await withTimeout(firstResult.received, 15_000, () => `Missing first result after ${decision}`);
      expect(resultFromModelInput(received.lastUserText)).toMatchObject(decision === 'allow-once'
        ? { status: 'ok' }
        : { status: 'error', error: { code: 'USER_DENIED' } });
      const cursor = client.markEvents();
      expect(firstResult.releaseText('Synthetic first result acknowledged.')).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type)
        .toBe('agent-run-finished');
      await waitForChatAndScriptIdle(client, chatId);
      expect(await scriptTurn(fixture, chatId, `after ${decision}`)('return 1')).toMatchObject({
        status: 'ok', value: 1,
      });
      expect(await rowBodies(client, target)).toEqual(decision === 'allow-once' ? [body] : []);
    }
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 120_000);

test('setting a chat Script choice to Off retires its approval and stops the waiting script', async () => {
  await withIntegrationFixture('chat-script-stop-running', async fixture => {
    const { client, directAgents, fakeProviders: { openAi } } = fixture;
    const rowCount = 4;
    const targetId = fixture.newChatId();
    await startChat(fixture, targetId, 'Synthetic row target context');
    const stoppedBodies = Array.from({ length: rowCount }, (_, index) => `Synthetic stopped row ${index + 1}`);
    const controlBodies = Array.from({ length: rowCount }, (_, index) => `Synthetic control row ${index + 1}`);
    const sourceFor = (bodies: string[]) => [
      ...bodies.map((body, index) =>
        `add_chat_row(chat_id=${JSON.stringify(targetId)}, body=${JSON.stringify(body)}, idempotency_key=${JSON.stringify(`row-${index + 1}`)})`),
      'return "Synthetic batch complete"',
    ].join('\n');

    const chatId = fixture.newChatId();
    await beginScript(fixture, chatId, 'Synthetic stopped batch prompt', sourceFor(stoppedBodies));
    const first = await chatRowApproval(client, chatId);
    await client.post(`${chatPolicyPath}/decision`, {
      chatId, approvalId: first.approvalId, decision: 'allow-once',
    });
    await chatRowApproval(client, chatId, first.approvalId);
    expect(await rowBodies(client, targetId)).toEqual([stoppedBodies[0]]);

    const stopLogCursor = fixture.garcon.logs.length;
    await saveChatChoice(fixture, chatId, 'off');
    await waitForStableState(
      'the suppressed stopped-script follow-up log line',
      async () => fixture.garcon.logs.slice(stopLogCursor).filter(
        line => line.includes('follow_up_suppressed') && line.includes('reason=Stale'),
      ),
      lines => lines.length > 0,
      { timeoutMs: 15_000, intervalMs: 25 },
    );
    await waitForChatAndScriptIdle(client, chatId);

    expect(await rowBodies(client, targetId)).toEqual([stoppedBodies[0]]);
    expect(await storedScriptResults(client, chatId)).toEqual([]);
    expect(scriptResultInputs(fixture)).toEqual([]);
    expect((await client.getChatSnapshot(chatId)).processingPhase).toBe(null);

    const afterPrompt = 'Synthetic turn after stopped script';
    const afterRequest = openAi.holdNext({ lastUserText: afterPrompt });
    const afterTurn = await client.runDirectChat({ chatId, content: afterPrompt, agent: directAgents.openAi });
    await withTimeout(afterRequest.received, 15_000, () => 'Missing turn after stopped script');
    expect(afterRequest.releaseText('Synthetic reply after stopped script.')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, afterTurn.turnId)).type).toBe('agent-run-finished');
    await waitForChatAndScriptIdle(client, chatId);
    expect(await rowBodies(client, targetId)).toEqual([stoppedBodies[0]]);
    expect(await storedScriptResults(client, chatId)).toEqual([]);
    expect(scriptResultInputs(fixture)).toEqual([]);
    expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    expect((await client.getChatSnapshot(chatId)).processingPhase).toBe(null);

    const controlChatId = fixture.newChatId();
    const controlResult = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    await beginScript(fixture, controlChatId, 'Synthetic control batch prompt', sourceFor(controlBodies));
    let previousApprovalId: string | undefined;
    for (let index = 0; index < rowCount; index += 1) {
      const approval = await chatRowApproval(client, controlChatId, previousApprovalId);
      previousApprovalId = approval.approvalId;
      await client.post(`${chatPolicyPath}/decision`, {
        chatId: controlChatId, approvalId: approval.approvalId, decision: 'allow-once',
      });
    }
    const received = await withTimeout(controlResult.received, 15_000,
      () => 'Missing script result for control batch');
    expect(resultFromModelInput(received.lastUserText)).toMatchObject({
      status: 'ok', value: 'Synthetic batch complete',
    });
    const controlCursor = client.markEvents();
    expect(controlResult.releaseText('Synthetic result acknowledged.')).toBe(true);
    expect((await client.waitForTurnTerminal(controlChatId, undefined, { afterIndex: controlCursor })).type)
      .toBe('agent-run-finished');
    await waitForChatAndScriptIdle(client, controlChatId);
    expect(await rowBodies(client, targetId)).toEqual([stoppedBodies[0], ...controlBodies]);
    expect(await storedScriptResults(client, controlChatId)).toMatchObject([
      { status: 'ok', effectCount: rowCount },
    ]);
    expect((await readPolicy(client, controlChatId)).chatScriptPermissions).toEqual('executor');
    expect((await client.getChatSnapshot(controlChatId)).processingPhase).toBe(null);
    expect(scriptResultInputs(fixture)).toHaveLength(1);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ manage_chats: 'ask' }) });
}, 120_000);

test('changing a chat Script choice or the executor Script rules drops a pending watch follow-up', async () => {
  await withIntegrationFixture('chat-script-watch-stop', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const originalExecutorRules = await executorScriptRules(client);
    const isWatchAggregate = (text: string) => text.startsWith('<garcon-script-result>') && text.includes('"turns":');

    async function startWatched(label: string) {
      const parent = fixture.newChatId();
      const run = directScriptRunner(fixture, parent, label);
      const childPrompt = `Synthetic child task for ${label}`;
      const held = openAi.holdNext({ lastUserText: childPrompt });
      const child = acceptedTurn(await run(`return start_child_chat(prompt=${JSON.stringify(childPrompt)})`));
      await withTimeout(held.received, 15_000, () => `Missing child model request for ${label}`);
      const turnRefs = JSON.stringify([{ chat_id: child.chat_id, turn_id: child.turn_id }]);
      const watchRun = await run(`return watch_child_turns(turns=${turnRefs})`);
      expect(watchRun.status).toBe('ok');
      const watchId = (watchRun.value as { watch_id: string }).watch_id;
      const requestOrdinal = watchRun.requestOrdinal;
      if (typeof watchId !== 'string' || typeof requestOrdinal !== 'number') {
        throw new Error('Missing watch receipt identity');
      }
      async function deliveries() {
        const modelInputs = openAi.requests()
          .map((request) => request.lastUserText)
          .filter((text) => isWatchAggregate(text) && text.includes(watchId));
        const messages = (await client.getMessages(parent)).messages.map(({ message }) => message);
        const updates = messages.flatMap((message) =>
          message.type === 'garcon-script-update' && message.updateId === 'watch:0'
            && message.requestOrdinal === requestOrdinal ? [message] : []);
        const inputs = messages.flatMap((message) =>
          message.type === 'user-message' && message.content.includes(watchId) ? [message.content] : []);
        return { modelInputs, updates, inputs };
      }
      async function expectDropped() {
        expect(await deliveries()).toEqual({ modelInputs: [], updates: [], inputs: [] });
        expect((await client.getExecutionControl(parent)).queue.entries).toEqual([]);
        expect((await client.getChatSnapshot(parent)).processingPhase).toBe(null);
        expect((await readPolicy(client, parent)).chatScriptPermissions).toBe('executor');
      }
      return { parent, child, held, watchId, deliveries, expectDropped };
    }

    async function settleDropped(watched: Awaited<ReturnType<typeof startWatched>>, answer: string, logCursor: number) {
      expect(watched.held.releaseText(answer)).toBe(true);
      expect((await client.waitForTurnTerminal(watched.child.chat_id, watched.child.turn_id)).type)
        .toBe('agent-run-finished');
      await waitForStableState(
        'the suppressed watch follow-up log line',
        async () => fixture.garcon.logs.slice(logCursor).filter(
          line => line.includes('follow_up_suppressed') && line.includes('reason=Stale'),
        ),
        lines => lines.length > 0,
        { timeoutMs: 15_000, intervalMs: 25 },
      );
      await waitForChatAndScriptIdle(client, watched.parent);
      await watched.expectDropped();
    }

    const stopped = await startWatched('interrupted watch');
    const logCursor = fixture.garcon.logs.length;
    const off = await saveChatChoice(fixture, stopped.parent, 'off');
    const back = await saveChatChoice(fixture, stopped.parent, 'executor');
    expect(back.policyRevision).not.toBe(off.policyRevision);
    await settleDropped(stopped, 'Synthetic interrupted child answer', logCursor);

    const control = await startWatched('undisturbed watch');
    const notice = openAi.holdNext({
      matchesLastUserText: text => isWatchAggregate(text) && text.includes(control.watchId),
    });
    expect(control.held.releaseText('Synthetic control child answer')).toBe(true);
    expect((await client.waitForTurnTerminal(control.child.chat_id, control.child.turn_id)).type)
      .toBe('agent-run-finished');
    const received = await withTimeout(notice.received, 15_000,
      () => 'Missing watch follow-up for undisturbed control');
    expect(resultFromModelInput(received.lastUserText)).toMatchObject({
      status: 'ok',
      value: {
        watch_id: control.watchId,
        turns: [{
          chat_id: control.child.chat_id,
          turn_id: control.child.turn_id,
          status: 'completed',
          text: 'Synthetic control child answer',
        }],
      },
    });
    const cursor = client.markEvents();
    expect(notice.releaseText('Synthetic watch notice received')).toBe(true);
    expect((await client.waitForTurnTerminal(control.parent, undefined, { afterIndex: cursor })).type)
      .toBe('agent-run-finished');
    await waitForChatAndScriptIdle(client, control.parent);
    const controlDeliveries = await control.deliveries();
    expect(controlDeliveries.modelInputs).toHaveLength(1);
    expect(controlDeliveries.updates).toHaveLength(1);
    expect(controlDeliveries.updates[0]).toMatchObject({ kind: 'watch', status: 'ok', count: 1 });
    expect((await client.getChatSnapshot(control.parent)).processingPhase).toBe(null);
    await stopped.expectDropped();

    const executorStopped = await startWatched('watch after executor rules changed');
    const executorCursor = fixture.garcon.logs.length;
    await setExecutorScriptRules(fixture, 'standard');
    await setExecutorScriptRules(fixture, originalExecutorRules);
    await settleDropped(executorStopped, 'Synthetic child answer after executor rules changed', executorCursor);
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 120_000);

test('a new chat observes its Script choice on the first turn', async () => {
  await withIntegrationFixture('chat-script-first-turn', async fixture => {
    const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
    const executorRules = await executorScriptRules(client);
    const choice: ScriptPermissions = { rules: {} };
    const chatId = fixture.newChatId();
    const prompt = 'Synthetic first-turn Script choice';
    const request = openAi.holdNext({ lastUserText: prompt });
    const { turnId } = await client.startChat({
      ...client.directStartRequest({
        chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
      }),
      chatScriptPermissions: choice,
    });
    await withTimeout(request.received, 15_000, () => 'The first turn never reached the synthetic model.');
    const denied = { status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } };
    expect(await completeScript(fixture, chatId, turnId, request, 'return list_chats()')).toMatchObject(denied);
    const ceiling = effectivePolicy(executorRules);
    expect(await readPolicy(client, chatId)).toMatchObject({
      chatScriptPermissions: choice, ceiling, effective: effectivePolicy({}),
    });
    expect(await persistedChoice(fixture, chatId)).toEqual(choice);
    expect(await scriptTurn(fixture, chatId, 'saved choice')('return chat_id()')).toMatchObject({ status: 'ok', value: chatId });

    const inherited = fixture.newChatId();
    await startChat(fixture, inherited, 'Synthetic inherited Script choice');
    expect(await readPolicy(client, inherited)).toMatchObject({
      chatScriptPermissions: 'executor', ceiling, effective: ceiling,
    });

    const malformed = fixture.newChatId();
    for (const chatScriptPermissions of [
      { mode: 'off', rules: { chat_id: 'allow' } },
      { rules: { chat_id: 'ask' } },
      { rules: { made_up: 'allow' } },
    ]) {
      expect(await rejectionOf(client.post('/api/v1/chats/start', {
        ...client.directStartRequest({
          chatId: malformed, content: 'Synthetic malformed Script choice',
          projectPath: executionDirs.project, agent: directAgents.openAi,
        }),
        chatScriptPermissions,
      }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
    }
    expect((await client.listChats()).sessions.some(({ id }) => id === malformed)).toBe(false);
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('a chat Script choice cannot widen an immutable launch restriction or the executor rules', async () => {
  await withIntegrationFixture('chat-script-choice-caps', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const executorRules = await executorScriptRules(client);
    const parent = fixture.newChatId();
    const run = directScriptRunner(fixture, parent, 'capped launch');
    const prompt = 'Synthetic capped child';
    const held = openAi.holdNext({ lastUserText: prompt });
    const child = acceptedTurn(await run(
      `return start_child_chat(prompt="${prompt}", script_permissions={})`,
    ));
    await withTimeout(held.received, 15_000, () => 'The capped child prompt never reached the model.');
    const denied = { status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } };
    expect(await completeScript(fixture, child.chat_id, child.turn_id, held, 'return list_chats()')).toMatchObject(denied);
    const ceiling = effectivePolicy({});
    const inherited = await readPolicy(client, child.chat_id);
    expect(inherited).toMatchObject({ chatScriptPermissions: 'executor', ceiling, effective: ceiling });

    const privileged: ScriptPermissions = 'privileged';
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(inherited, privileged));
    expect(saved).toMatchObject({ chatScriptPermissions: privileged, ceiling, effective: ceiling });
    const childTurn = scriptTurn(fixture, child.chat_id, 'widened child');
    expect(await childTurn('return chat_id()')).toMatchObject({ status: 'ok', value: child.chat_id });
    expect(await childTurn(`return read_chat("${parent}", limit=5)["chat_id"]`)).toMatchObject(denied);

    const widened: ScriptPermissions = { rules: { read_chats: 'allow' } };
    const parentSaved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, parent), widened));
    expect(parentSaved).toMatchObject({ chatScriptPermissions: widened, ceiling: effectivePolicy(executorRules) });
    expect(parentSaved.effective).toEqual(effectivePolicy({}));
    expect(await run(`return read_chat("${child.chat_id}", limit=5)["chat_id"]`)).toMatchObject(denied);
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);

test('a stale revision, view or ownership cannot replace a chat Script choice', async () => {
  await withIntegrationFixture('chat-script-choice-stale', async fixture => {
    const { client } = fixture;
    const executorRules = await executorScriptRules(client);
    const chatId = fixture.newChatId();
    await startChat(fixture, chatId, 'Synthetic stale choice');
    const first = await readPolicy(client, chatId);
    const off = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(first, 'off'));
    expect(off).toMatchObject({ chatScriptPermissions: 'off', effective: { ...effectivePolicy({}), enabled: false } });
    const staleRevision = { status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } };
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(first, 'executor'))))
      .toMatchObject(staleRevision);
    expect(await rejectionOf(client.put(chatPolicyPath, {
      ...chatPolicyRequest(off, 'executor'), transcriptViewId: crypto.randomUUID(),
    }))).toMatchObject({ status: 409, body: { errorCode: 'STALE_TRANSCRIPT_VIEW' } });
    expect(await rejectionOf(client.put(chatPolicyPath, {
      ...chatPolicyRequest(off, 'executor'), agentOwnershipEpoch: crypto.randomUUID(),
    }))).toMatchObject({ status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } });
    expect(await readPolicy(client, chatId)).toEqual(off);

    await setExecutorScriptRules(fixture, { read_chats: 'allow' });
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(off, 'executor'))))
      .toMatchObject(staleRevision);
    const fresh = await readPolicy(client, chatId);
    expect(fresh).toMatchObject({
      chatScriptPermissions: 'off', ceiling: effectivePolicy({ ...executorRules, read_chats: 'allow' }),
    });
    const followed = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(fresh, 'executor'));
    expect(followed.chatScriptPermissions).toEqual('executor');
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('a chat keeps its Script choice when its agent or executor changes', async () => {
  await withIntegrationFixture('chat-script-choice-move', async fixture => {
    const { client, directAgents } = fixture;
    const executorRules = await executorScriptRules(client);
    const chatId = fixture.newChatId();
    await startChat(fixture, chatId, 'Synthetic choice before a move');
    const choice: ScriptPermissions = { rules: {} };
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, chatId), choice));
    const effective = effectivePolicy({});
    expect(saved).toMatchObject({ chatScriptPermissions: choice, effective });

    const { agentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
    const switched = await client.post<AgentHandoffCommandResponse>('/api/v1/chats/agent-handoff', {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: client.directHandoffRequest({ agent: directAgents.openAiResponses, expectedAgentOwnershipEpoch: agentOwnershipEpoch }),
    });
    expect(switched.chat.agentOwnershipEpoch).not.toBe(agentOwnershipEpoch);
    expect(await readPolicy(client, chatId)).toMatchObject({ chatScriptPermissions: choice, effective });
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(saved, 'executor'))))
      .toMatchObject({ status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } });

    if (client.executorId === 'local') return;
    const local = directAgents.openAi;
    await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${local.provider.providerId}`, {});
    const moved = await client.handoffDirectChat({
      chatId, agent: local, content: 'Synthetic move to Local', executorId: 'local', projectPath: fixture.dirs.project,
    });
    await client.waitForTurnTerminal(chatId, moved.turnId);
    const { localScript } = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
    const onLocal = await readPolicy(client, chatId);
    expect(onLocal).toMatchObject({ chatScriptPermissions: choice, ceiling: effectivePolicy(typeof localScript.limit === 'string' ? scriptPreset(localScript.limit) : localScript.limit.rules) });
    expect(onLocal.effective).toEqual(effective);
    expect(await scriptTurn(fixture, chatId, 'moved choice')('return list_chats()'))
      .toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);
