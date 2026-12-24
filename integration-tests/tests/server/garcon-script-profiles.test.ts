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
  completeScript, directScriptRunner, prepareScriptWorkspace, setExecutorScriptRules, waitForApproval,
  workspacePolicyRequest,
} from '../../support/garcon-script.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';

const workspacePath = '/api/v1/script-permissions/workspace';
const chatPolicyPath = '/api/v1/chats/script-permissions';

type RuleValues = Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>;

function effectivePolicy(rules: RuleValues): EffectiveScriptPolicy {
  return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map(key => [key, { value: rules[key] ?? 'deny' }])) as EffectiveScriptPolicy;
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
  return client.executorId === 'local'
    ? (await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).localScript.rules
    : (await client.get<ExecutorScriptPolicySnapshot>(
      `/api/v1/script-permissions/executors/${client.executorId}`)).script.rules;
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
    const privileged = { rules: scriptPreset('privileged'), scope: 'this-executor' } as const;
    expect(initial.localScript).toEqual(privileged);
    expect(initial.initialScript).toEqual(privileged);
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const worker = client.executorId === 'local' ? null : await client.get<ExecutorScriptPolicySnapshot>(route);
    const initialScript: ExecutorScriptRules = {
      scope: 'all-executors', rules: { ...scriptPreset('read-only'), export_chat: 'allow' },
    };
    const request = {
      ...workspacePolicyRequest(initial),
      localScript: { scope: 'direct', rules: scriptPreset('off') },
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
    expect(chat.effective.chat_id.value).toBe(worker ? 'allow' : 'deny');
    expect(chat).not.toHaveProperty('scriptPermissions');
    expect(chat.chatScriptPermissions).toEqual({ mode: 'executor' });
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
    expect(inherited.chatScriptPermissions).toEqual({ mode: 'executor' });
    expect(inherited.ceiling).toEqual(effectivePolicy(executorRules));
    expect(inherited.effective).toEqual(inherited.ceiling);

    const narrow: ScriptPermissions = { mode: 'custom', rules: { read_chat: 'deny' } };
    const cursor = client.markEvents();
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(inherited, narrow));
    const narrowed = effectivePolicy({ ...executorRules, read_chat: 'deny' });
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

    await setExecutorScriptRules(fixture, { read_chat: 'allow' });
    const loosened = await readPolicy(client, chatId);
    expect(loosened.chatScriptPermissions).toEqual(narrow);
    expect(loosened.ceiling).toEqual(effectivePolicy({ ...executorRules, read_chat: 'allow' }));
    expect(loosened.effective).toEqual(narrowed);
    expect((await readPolicy(client, target)).effective).toEqual(loosened.ceiling);

    await fixture.restartGarcon();
    expect(await readPolicy(fixture.client, chatId)).toMatchObject({ chatScriptPermissions: narrow, effective: narrowed });
    const followed = await fixture.client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(
      await readPolicy(fixture.client, chatId), { mode: 'executor' }));
    expect(followed.chatScriptPermissions).toEqual({ mode: 'executor' });
    expect(followed.ceiling).toEqual(loosened.ceiling);
    expect(followed.effective).toEqual(loosened.ceiling);
    expect(await waitForPersistedChat({
      directories: fixture.dirs, chatId, select: (chat) => (Object.hasOwn(chat, 'chatScriptPermissions') ? null : chat),
      timeoutMessage: 'The inherited Script choice stayed in chats.json',
    })).not.toHaveProperty('chatScriptPermissions');
    expect(await scriptTurn(fixture, chatId, 'inherited again')(readTarget)).toMatchObject({ status: 'ok', value: target });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ read_chat: 'ask' }) });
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
    const narrow: ScriptPermissions = { mode: 'custom', rules: { read_chat: 'deny' } };
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, chatId), narrow));
    expect(saved).toMatchObject({ chatScriptPermissions: narrow, approval: null, sessionGrants: [] });
    expect(await rejectionOf(client.post(`${chatPolicyPath}/decision`, {
      chatId, approvalId: pending.approvalId, decision: 'allow-once',
    }))).toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } });
    expect(await readPolicy(client, chatId)).toMatchObject({ approval: null, sessionGrants: [] });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ read_chat: 'ask' }) });
}, 60_000);

test('a new chat observes its Script choice on the first turn', async () => {
  await withIntegrationFixture('chat-script-first-turn', async fixture => {
    const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
    const executorRules = await executorScriptRules(client);
    const choice: ScriptPermissions = { mode: 'custom', rules: { chat_id: 'deny' } };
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
    expect(await completeScript(fixture, chatId, turnId, request, 'return chat_id()')).toMatchObject(denied);
    const ceiling = effectivePolicy(executorRules);
    expect(await readPolicy(client, chatId)).toMatchObject({
      chatScriptPermissions: choice, ceiling, effective: effectivePolicy({ ...executorRules, chat_id: 'deny' }),
    });
    expect(await persistedChoice(fixture, chatId)).toEqual(choice);
    expect(await scriptTurn(fixture, chatId, 'saved choice')('return chat_id()')).toMatchObject(denied);

    const inherited = fixture.newChatId();
    await startChat(fixture, inherited, 'Synthetic inherited Script choice');
    expect(await readPolicy(client, inherited)).toMatchObject({
      chatScriptPermissions: { mode: 'executor' }, ceiling, effective: ceiling,
    });

    const malformed = fixture.newChatId();
    for (const chatScriptPermissions of [
      { mode: 'off', rules: { chat_id: 'allow' } },
      { mode: 'custom', rules: { chat_id: 'ask' } },
      { mode: 'custom', rules: { made_up: 'allow' } },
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
      `return start_chat(prompt="${prompt}", script_permissions={"mode":"custom","rules":{"chat_id":"deny"}})`,
    ));
    await withTimeout(held.received, 15_000, () => 'The capped child prompt never reached the model.');
    const denied = { status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } };
    expect(await completeScript(fixture, child.chat_id, child.turn_id, held, 'return chat_id()')).toMatchObject(denied);
    const ceiling = effectivePolicy({ ...executorRules, chat_id: 'deny' });
    const inherited = await readPolicy(client, child.chat_id);
    expect(inherited).toMatchObject({ chatScriptPermissions: { mode: 'executor' }, ceiling, effective: ceiling });

    const privileged: ScriptPermissions = { mode: 'custom', rules: scriptPreset('privileged') };
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(inherited, privileged));
    expect(saved).toMatchObject({ chatScriptPermissions: privileged, ceiling, effective: ceiling });
    const childTurn = scriptTurn(fixture, child.chat_id, 'widened child');
    expect(await childTurn('return chat_id()')).toMatchObject(denied);
    expect(await childTurn(`return read_chat("${parent}", limit=5)["chat_id"]`)).toMatchObject(denied);

    const widened: ScriptPermissions = { mode: 'custom', rules: { read_chat: 'allow' } };
    const parentSaved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, parent), widened));
    expect(parentSaved).toMatchObject({ chatScriptPermissions: widened, ceiling: effectivePolicy(executorRules) });
    expect(parentSaved.effective).toEqual(parentSaved.ceiling);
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
    const off = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath, chatPolicyRequest(first, { mode: 'off' }));
    expect(off).toMatchObject({ chatScriptPermissions: { mode: 'off' }, effective: effectivePolicy({}) });
    const staleRevision = { status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } };
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(first, { mode: 'executor' }))))
      .toMatchObject(staleRevision);
    expect(await rejectionOf(client.put(chatPolicyPath, {
      ...chatPolicyRequest(off, { mode: 'executor' }), transcriptViewId: crypto.randomUUID(),
    }))).toMatchObject({ status: 409, body: { errorCode: 'STALE_TRANSCRIPT_VIEW' } });
    expect(await rejectionOf(client.put(chatPolicyPath, {
      ...chatPolicyRequest(off, { mode: 'executor' }), agentOwnershipEpoch: crypto.randomUUID(),
    }))).toMatchObject({ status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } });
    expect(await readPolicy(client, chatId)).toEqual(off);

    await setExecutorScriptRules(fixture, { list_chats: 'allow' });
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(off, { mode: 'executor' }))))
      .toMatchObject(staleRevision);
    const fresh = await readPolicy(client, chatId);
    expect(fresh).toMatchObject({
      chatScriptPermissions: { mode: 'off' }, ceiling: effectivePolicy({ ...executorRules, list_chats: 'allow' }),
    });
    const followed = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(fresh, { mode: 'executor' }));
    expect(followed.chatScriptPermissions).toEqual({ mode: 'executor' });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('a chat keeps its Script choice when its agent or executor changes', async () => {
  await withIntegrationFixture('chat-script-choice-move', async fixture => {
    const { client, directAgents } = fixture;
    const executorRules = await executorScriptRules(client);
    const chatId = fixture.newChatId();
    await startChat(fixture, chatId, 'Synthetic choice before a move');
    const choice: ScriptPermissions = { mode: 'custom', rules: { chat_id: 'deny' } };
    const saved = await client.put<ChatScriptPolicySnapshot>(chatPolicyPath,
      chatPolicyRequest(await readPolicy(client, chatId), choice));
    const effective = effectivePolicy({ ...executorRules, chat_id: 'deny' });
    expect(saved).toMatchObject({ chatScriptPermissions: choice, effective });

    const { agentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
    const switched = await client.post<AgentHandoffCommandResponse>('/api/v1/chats/agent-handoff', {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: client.directHandoffRequest({ agent: directAgents.openAiResponses, expectedAgentOwnershipEpoch: agentOwnershipEpoch }),
    });
    expect(switched.chat.agentOwnershipEpoch).not.toBe(agentOwnershipEpoch);
    expect(await readPolicy(client, chatId)).toMatchObject({ chatScriptPermissions: choice, effective });
    expect(await rejectionOf(client.put(chatPolicyPath, chatPolicyRequest(saved, { mode: 'executor' }))))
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
    expect(onLocal).toMatchObject({ chatScriptPermissions: choice, ceiling: effectivePolicy(localScript.rules) });
    expect(onLocal.effective).toEqual(effectivePolicy({ ...localScript.rules, chat_id: 'deny' }));
    expect(await scriptTurn(fixture, chatId, 'moved choice')('return chat_id()'))
      .toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);
