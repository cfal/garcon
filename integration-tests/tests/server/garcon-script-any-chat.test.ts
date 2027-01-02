import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot, PreamblesMutationResponse } from '../../../contract/preambles.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText, type FakeClaudeModel } from '../../support/fake-claude-model.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { executionBackend } from '../../support/execution-backend.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import {
  completeScript, directScriptRunner, prepareScriptWorkspace, resultFromModelInput, scriptKeywords,
  setExecutorScriptRules, waitForApproval, workflowDecision,
} from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';

const prepareControllerWorkspace = prepareScriptWorkspace({ read_chats: 'allow', run_chats: 'allow' });
type Turn = { chat_id: string; turn_id: string };

function accepted(result: Record<string, unknown>) {
  expect(result.status).toBe('ok');
  const turn = result.value as Turn;
  expect(typeof turn.chat_id).toBe('string');
  expect(typeof turn.turn_id).toBe('string');
  return turn;
}

function decide({ client }: IntegrationFixture, chatId: string, decision: 'deny' | 'allow-once', endpoint?: string) {
  return async () => {
    const route = '/api/v1/chats/script-permissions';
    const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
    expect(approval.allowsSession).toBe(false);
    if (endpoint) expect(approval.operation.details.some(line => line.includes(`endpoint ${endpoint}`))).toBe(true);
    await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision });
  };
}

test('independent chats have no parent and their exact turns can be read, resumed, watched and stopped', async () => {
  await withIntegrationFixture('script-any-chat', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const caller = fixture.newChatId();
    const run = directScriptRunner(fixture, caller, 'independent chat');
    expect(await run(`return resume_chat("${caller}", "Refuse self")`)).toMatchObject({
      status: 'error', error: { code: 'CHILD_COMMAND_REFUSED' }, effects: [],
    });
    const first = openAi.holdNext({ lastUserText: 'Independent review' });
    const turn = accepted(await run('return start_chat("Independent review", tags=["review"], preambles=[], message_title="Review")'));
    await withTimeout(first.received, 15_000, () => 'Missing independent review');
    expect(first.releaseText('Independent answer')).toBe(true);
    const id = turn.chat_id;
    await client.waitForTurnTerminal(id, turn.turn_id);
    const independent = (await client.listChats()).sessions.find(chat => chat.id === id);
    expect(independent?.id).toBe(id);
    expect(independent?.parentChatId).toBeFalsy();
    expect(independent?.tags).toContain('review');
    const prompt = (await client.getMessages(id)).messages.find(({ message }) => message.type === 'user-message');
    expect(prompt?.message).toMatchObject({ content: 'Independent review', presentation: { title: 'Review' } });
    expect(await run('return list_child_chats()')).toMatchObject({ value: { items: [] } });
    expect(await run(`return get_turn(${JSON.stringify(turn)})`)).toMatchObject({
      status: 'ok', value: { status: 'completed', text: 'Independent answer' },
    });
    for (const call of [
      `get_child_turn(${JSON.stringify(turn)})`, `watch_child_turns([${JSON.stringify(turn)}])`,
      `stop_child_chat("${id}")`, `resume_child_chat("${id}", "Refused")`, `stop_chat("${caller}")`,
    ]) expect(await run(`return ${call}`)).toMatchObject({ status: 'error', effects: [] });

    const held = openAi.holdNext({ lastUserText: `<garcon-message from="${caller}">\nContinue review\n</garcon-message>` });
    const next = accepted(await run(`return resume_chat("${id}", "Continue review", message_title="Follow-up", color="abcdef", collapsible=True)`));
    expect(next).toMatchObject({ delivery: 'started' });
    await withTimeout(held.received, 15_000, () => 'Missing resumed review');
    const prompts = (await client.getMessages(id)).messages.filter(({ message }) => message.type === 'user-message');
    expect(prompts.at(-1)?.message).toMatchObject({ presentation: { title: 'Follow-up', disclosure: 'collapsed', style: 'custom', customStyle: { lightAccent: '#abcdef', darkAccent: '#abcdef' } } });
    const busy = `return resume_chat("${id}", "Wait for review")`;
    expect(await run(busy)).toMatchObject({ status: 'error', error: { code: 'BUSY' } });
    const queued = await client.enqueueNew(id, 'Waiting input');
    const aborted = held.expectAbort();
    expect(await run(`return stop_chat("${id}")`)).toMatchObject({ status: 'ok', value: { chat_id: id } });
    await aborted;
    await client.waitForTurnTerminal(id, next.turn_id);
    expect(await run(busy)).toMatchObject({ status: 'error', error: { code: 'BUSY' } });
    expect((await client.getExecutionControl(id)).queue.entries).toMatchObject([{ id: queued.entryId }]);
    expect(await run(`return resume_chat("${fixture.newChatId()}", "Unknown chat")`)).toMatchObject({
      status: 'error', error: { code: 'CHILD_COMMAND_REFUSED' },
    });
    const callback = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') && text.includes('"turns":') });
    expect(await run(`return watch_turns([${JSON.stringify(next)}])`)).toMatchObject({ status: 'ok' });
    const notice = await withTimeout(callback.received, 15_000, () => 'Missing stopped turn notice');
    expect(callback.releaseText('Received')).toBe(true);
    expect(resultFromModelInput(notice.lastUserText)).toMatchObject({ value: { turns: [{ chat_id: id, turn_id: next.turn_id, status: 'interrupted' }] } });
  }, { prepareControllerWorkspace });
}, 90_000);

test('start and resume refusals name caller selection errors', async () => {
  await withIntegrationFixture('script-selection-refusals', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'selection refusal');
    const cases = [
      ['agent_id="missing-agent", model="integration-echo"', 'agent'],
      ['model="missing-model"', 'model'],
      ['provider_id="missing-provider", model="integration-echo"', 'provider'],
      ['endpoint_id="missing-endpoint"', 'endpoint'],
      ['reasoning_effort="persistent"', 'reasoning_effort'],
      ['agent_id="shell", model="notes", reasoning_effort="high"', 'reasoning_effort'],
      ['permission_mode="plan"', 'permission_mode'],
    ] as const;
    for (const [option, reason] of cases) {
      expect(await run(`return start_chat("Invalid selection", ${option})`)).toMatchObject({
        status: 'error',
        error: { code: 'START_REFUSED', function: 'start_chat', message: expect.stringContaining(reason) },
        effects: [],
      });
    }
    const target = accepted(await run('return start_chat("Selection target")'));
    await fixture.client.waitForTurnTerminal(target.chat_id, target.turn_id);
    const discovery = await run(`return [list_agents(executor_id="${fixture.client.executorId}"), list_models("${fixture.directAgents.openAi.agentId}")]`);
    expect(discovery).toMatchObject({ status: 'ok' });
    const [agents, models] = discovery.value as [
      { items: Array<{ agent_id: string; reasoning_efforts: string[] }> },
      { items: Array<{ model: string }> },
    ];
    expect(agents.items.some(agent => agent.agent_id === fixture.directAgents.openAi.agentId && agent.reasoning_efforts.includes('high'))).toBe(true);
    expect(models.items.some(model => model.model === fixture.directAgents.openAi.provider.model)).toBe(true);
    await setExecutorScriptRules(fixture, { read_chats: 'deny', run_chats: 'allow' });
    for (const [option, reason] of cases) {
      expect(await run(`return resume_chat("${target.chat_id}", "Invalid resume", ${option})`)).toMatchObject({
        status: 'error',
        error: { code: 'CHILD_COMMAND_REFUSED', function: 'resume_chat', message: expect.stringContaining(reason) },
        effects: [],
      });
    }
  }, { prepareControllerWorkspace });
}, 90_000);

test('child and any-chat calls check separate rules even for a direct child', async () => {
  await withIntegrationFixture('script-any-read', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'read rules');
    const turn = accepted(await run('return start_child_chat("Child review")'));
    await fixture.client.waitForTurnTerminal(turn.chat_id, turn.turn_id);
    await setExecutorScriptRules(fixture, { read_chats: 'allow', run_chats: 'deny', run_child_chats: 'allow' });
    const args = JSON.stringify(turn);
    for (const call of [
      'start_chat("Refused")', `resume_chat("${turn.chat_id}", "Refused")`, `stop_chat("${turn.chat_id}")`,
    ]) {
      expect(await run(`return ${call}`)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [] });
    }
    await setExecutorScriptRules(fixture, { read_chats: 'deny', run_chats: 'allow', run_child_chats: 'allow' });
    for (const call of [
      `get_turn(${args})`, `watch_turns([${JSON.stringify(turn)}])`,
    ]) {
      expect(await run(`return ${call}`)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [] });
    }
    expect(await run(`return get_child_turn(${args})`)).toMatchObject({ status: 'ok' });
    await setExecutorScriptRules(fixture, { read_chats: 'allow', run_chats: 'allow', run_child_chats: 'deny' });
    for (const call of ['start_child_chat("Refused")', `resume_child_chat("${turn.chat_id}", "Refused")`, `stop_child_chat("${turn.chat_id}")`]) {
      expect(await run(`return ${call}`)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [] });
    }
  }, { prepareControllerWorkspace });
}, 60_000);

test('resume_child_chat names an invalid model under Ask', async () => {
  await withIntegrationFixture('script-child-model-ask', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'child model ask');
    const child = accepted(await run('return start_child_chat("Child target")'));
    await fixture.client.waitForTurnTerminal(child.chat_id, child.turn_id);
    await setExecutorScriptRules(fixture, { run_child_chats: 'ask', read_chats: 'deny' });
    const result = await run(`return resume_child_chat("${child.chat_id}", "Bad model", model="missing-model")`);
    expect(result).toMatchObject({
      status: 'error',
      error: { code: 'CHILD_COMMAND_REFUSED', message: expect.stringContaining('list_models(agent_id, executor_id=…)') },
      effects: [],
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'allow' }) });
}, 60_000);

test('caller mode refusal does not disclose whether the target chat exists', async () => {
  await withIntegrationFixture('script-mode-target-disclosure', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'mode target disclosure');
    const target = accepted(await run('return start_chat("Existing target")'));
    await fixture.client.waitForTurnTerminal(target.chat_id, target.turn_id);
    await setExecutorScriptRules(fixture, { read_chats: 'deny', run_chats: 'ask' });
    const existing = await run(`return resume_chat("${target.chat_id}", "Broader mode", permission_mode="bypassPermissions")`);
    const missing = await run(`return resume_chat("${fixture.newChatId()}", "Broader mode", permission_mode="bypassPermissions")`);
    expect(existing).toMatchObject({ status: 'error', effects: [] });
    expect(missing).toMatchObject({ status: 'error', effects: [] });
    expect(existing.error).toEqual(missing.error);
    expect(existing.error).toMatchObject({ code: 'CHILD_COMMAND_REFUSED', message: expect.stringContaining('permission_mode') });
    const existingEffort = await run(`return resume_chat("${target.chat_id}", "Unsupported effort", agent_id="shell", model="notes", reasoning_effort="high")`);
    const missingEffort = await run(`return resume_chat("${fixture.newChatId()}", "Unsupported effort", agent_id="shell", model="notes", reasoning_effort="high")`);
    expect(existingEffort.error).toEqual(missingEffort.error);
    expect(existingEffort.error).toMatchObject({
      code: 'CHILD_COMMAND_REFUSED', message: 'The requested chat or its settings are unavailable.',
    });
  }, { prepareControllerWorkspace });
}, 60_000);

test.skipIf(executionBackend() === 'local')('resume names a disconnected target executor without read_chats', async () => {
  await withIntegrationFixture('script-disconnected-target', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const local = await GarconTestClient.connect(fixture.garcon.baseUrl, {
      authToken: fixture.garcon.authToken, executorId: 'local',
    });
    const provider = await local.createOpenAiProvider(openAi.baseUrl);
    const agent = { ...fixture.directAgents.openAi, provider };
    const caller = fixture.newChatId();
    let sequence = 0;
    const run = async (source: string) => {
      const content = `Synthetic disconnected target ${++sequence}`;
      const request = openAi.holdNext({ lastUserText: content });
      const input = {
        chatId: caller, content, projectPath: fixture.executionDirs.project,
        agent, executorId: 'local',
      };
      const turn = sequence === 1 ? await client.startDirectChat(input) : await client.runDirectChat(input);
      await withTimeout(request.received, 15_000, () => 'Missing local caller request');
      return completeScript(fixture, caller, turn.turnId, request, source);
    };
    const targetId = fixture.newChatId();
    const targetRequest = openAi.holdNext({ lastUserText: 'Remote target' });
    const targetTurn = await client.startDirectChat({
      chatId: targetId, content: 'Remote target', projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi,
    });
    await withTimeout(targetRequest.received, 15_000, () => 'Missing remote target request');
    targetRequest.releaseText('Remote target done.');
    await client.waitForTurnTerminal(targetId, targetTurn.turnId);
    await setExecutorScriptRules({ client: local }, { read_chats: 'deny', run_chats: 'ask' }, 'this-executor');
    const existing = await run(`return resume_chat("${targetId}", "Broader mode", permission_mode="bypassPermissions")`);
    const missing = await run(`return resume_chat("${fixture.newChatId()}", "Broader mode", permission_mode="bypassPermissions")`);
    expect(existing.error).toEqual(missing.error);
    expect(existing.error).toMatchObject({ code: 'CHILD_COMMAND_REFUSED', message: expect.stringContaining('permission_mode') });
    await setExecutorScriptRules({ client: local }, { read_chats: 'deny', run_chats: 'allow' }, 'all-executors');
    await local.close();
    await fixture.stopExecutorWorker();
    expect(await run(`return resume_chat("${targetId}", "Disconnected")`)).toMatchObject({
      status: 'error',
      error: { code: 'CHILD_COMMAND_REFUSED', message: "The chat's executor is unavailable. Resume it when the executor is available, or choose another chat." },
      effects: [],
    });
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'allow', run_chats: 'allow' }, 'all-executors'),
  });
}, 60_000);

test('direct API callers need one approval for each outside project even in bypass', async () => {
  await withIntegrationFixture('script-any-folder', async fixture => {
    const { client, executionDirs, directAgents, fakeProviders: { openAi } } = fixture;
    const caller = fixture.newChatId();
    const projectPath = join(executionDirs.project, 'caller');
    const outside = join(executionDirs.project, 'other-project');
    await mkdir(projectPath);
    await mkdir(outside);
    const run = async (source: string, pending: () => Promise<void>) => {
      const content = 'Synthetic folder approval';
      const request = openAi.holdNext({ lastUserText: content });
      const input = { chatId: caller, content, projectPath, agent: directAgents.openAi };
      const turn = (await client.listChats()).sessions.some(chat => chat.id === caller)
        ? await client.runDirectChat(input) : await client.startDirectChat(input);
      await withTimeout(request.received, 15_000, () => 'Missing folder caller');
      return completeScript(fixture, caller, turn.turnId, request, source, pending);
    };
    const source = `return start_chat("Outside project", project_path=${JSON.stringify(outside)})`;
    const withScript = `return start_chat("Outside project", project_path=${JSON.stringify(outside)}, preambles=["AmP:oracle"])`;
    expect(await run(withScript, async () => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
      expect(approval.operation.details.join(' ')).toContain('garcon-amp (amp:oracle)');
      await client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'deny' });
    })).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    const approved = accepted(await run(source, decide(fixture, caller, 'allow-once')));
    expect((await client.getChatSnapshot(approved.chat_id)).chat.projectPath).toBe(outside);
    const update = `return resume_chat("${approved.chat_id}", "Outside update", reasoning_effort="high")`;
    expect(await run(update, decide(fixture, caller, 'deny'))).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    const chatId = fixture.newChatId();
    const content = 'Synthetic bypass caller';
    const initial = openAi.holdNext({ lastUserText: content });
    const turn = await client.startChat({
      ...client.directStartRequest({ chatId, content, agent: directAgents.openAi, projectPath }),
      permissionMode: 'bypassPermissions',
    });
    await withTimeout(initial.received, 15_000, () => 'Missing bypass caller');
    expect(await completeScript(fixture, chatId, turn.turnId, initial, source, decide(fixture, chatId, 'deny')))
      .toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
  }, { prepareControllerWorkspace });
}, 90_000);

test('resume asks once outside Default and allows direct API handoffs in Default', async () => {
  await withIntegrationFixture('script-any-agent', async fixture => {
    const caller = fixture.newChatId();
    const run = directScriptRunner(fixture, caller, 'handoff');
    const first = accepted(await run('return start_chat("Before handoff", reasoning_effort="high")'));
    await fixture.client.waitForTurnTerminal(first.chat_id, first.turn_id);
    const current = fixture.directAgents.openAi.provider;
    const model = 'integration-alternate';
    await fixture.client.put(`/api/v1/api-providers?id=${current.providerId}`, {
      endpoint: { id: current.endpointId, models: [
        { value: current.model, label: 'Integration Echo' }, { value: model, label: 'Alternate' },
      ] },
    });
    const changed = accepted(await run(`return resume_chat("${first.chat_id}", "Change model", model="${model}")`));
    await fixture.client.waitForTurnTerminal(changed.chat_id, changed.turn_id);
    expect(fixture.fakeProviders.openAi.requests().find(request => request.lastUserText.includes('\nChange model\n'))?.body.model).toBe(model);
    const { agentId, provider } = fixture.directAgents.openAiResponses;
    const options = scriptKeywords({ agent_id: agentId, provider_id: provider.providerId, endpoint_id: provider.endpointId, model: provider.model });
    const source = `return resume_chat("${first.chat_id}", "After handoff", ${options})`;
    const chatId = fixture.newChatId();
    const content = 'Ask before handoff';
    const request = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
    const turn = await fixture.client.startChat({
      ...fixture.client.directStartRequest({ chatId, content, agent: fixture.directAgents.openAi, projectPath: fixture.executionDirs.project }),
      permissionMode: 'acceptEdits',
    });
    await withTimeout(request.received, 15_000, () => 'Missing handoff caller');
    expect(await completeScript(fixture, chatId, turn.turnId, request, source, decide(fixture, chatId, 'deny', provider.endpointId)))
      .toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    await setExecutorScriptRules(fixture, { run_chats: 'ask' });
    const stale = await run(source, async () => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
      await fixture.client.put(`/api/v1/api-providers?id=${provider.providerId}`, {
        endpoint: { id: provider.endpointId, models: [{ value: provider.model, label: 'Edited model' }] },
      });
      await fixture.client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-once' });
    });
    expect(stale).toMatchObject({ status: 'error', error: { code: 'CHILD_COMMAND_REFUSED' } });
    expect((await fixture.client.getChatSnapshot(first.chat_id)).chat.agentId).toBe(fixture.directAgents.openAi.agentId);
    await setExecutorScriptRules(fixture, { run_chats: 'allow' });
    const handedOff = await run([
      `before = chat_status("${first.chat_id}")["agent_id"]`,
      `turn = ${source.replace('return ', '')}`,
      'return [before, turn]',
    ].join('\n'));
    expect(handedOff).toMatchObject({
      status: 'ok', value: [fixture.directAgents.openAi.agentId, { chat_id: first.chat_id, delivery: 'started' }],
    });
    await fixture.client.waitForTurnTerminal(first.chat_id, (handedOff.value as [string, { turn_id: string }])[1].turn_id);
    const raise = `return resume_chat("${first.chat_id}", "Raise mode", permission_mode="acceptEdits")`;
    const raised = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
    const retry = await fixture.client.runChat({
      ...fixture.client.directRunRequest({ chatId, content, agent: fixture.directAgents.openAi }),
      permissionMode: 'acceptEdits',
    });
    await withTimeout(raised.received, 15_000, () => 'Missing mode change caller');
    expect(await completeScript(fixture, chatId, retry.turnId, raised, raise, decide(fixture, chatId, 'deny')))
      .toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    expect((await fixture.client.getChatSnapshot(first.chat_id)).chat).toMatchObject({ agentId, model: provider.model, thinkingMode: 'high' });
  }, { prepareControllerWorkspace });
}, 90_000);

test('only independent starts inherit matching preambles and an explicit empty selection overrides them', async () => {
  await withIntegrationFixture('script-independent-defaults', async fixture => {
    const { client, directAgents } = fixture;
    const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const { snapshot } = await client.post<{ snapshot: PreamblesSnapshot }>('/api/v1/preambles', {
      expectedRevision: catalog.revision,
      preamble: {
        title: 'Review instructions', snippetShortName: 'review', content: 'Synthetic review preamble', enabled: true, scope: { type: 'global' },
        agentIds: [directAgents.openAi.agentId], tagFilter: { mode: 'all', tags: ['review'] },
      },
    });
    const preamble = snapshot.preambles.find(entry => entry.title === 'Review instructions');
    expect(preamble).toBeDefined();
    const run = directScriptRunner(fixture, fixture.newChatId(), 'default preambles');
    for (const [call, expected] of [
      ['start_chat("With defaults", tags=["Review"])', true],
      ['start_chat("No defaults", tags=["review"], preambles=[])', false],
      ['start_chat("By alias", preambles=["REVIEW"])', true],
      ['start_child_chat("Child", tags=["review"])', false],
    ] as const) {
      const turn = accepted(await run(`return ${call}`));
      await client.waitForTurnTerminal(turn.chat_id, turn.turn_id);
      const { selection } = await client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${turn.chat_id}`);
      expect(selection.orderedPreambleIds.some(id => id === preamble?.id)).toBe(expected);
    }
  }, { prepareControllerWorkspace });
}, 60_000);

async function withToolTarget(
  name: string, run: (fixture: IntegrationFixture, target: string, model: FakeClaudeModel) => Promise<void>,
  cli = false,
) {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    await (cli ? withCliFixture : withIntegrationFixture)(name, async fixture => {
      const target = fixture.newChatId();
      claude.model.scriptTurn([claudeText('Ready')]);
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: target, projectPath: fixture.executionDirs.project, command: 'Prepare review', permissionMode: 'bypassPermissions',
      }));
      await fixture.client.waitForTurnTerminal(target, turn.turnId);
      await run(fixture, target, claude.model);
      claude.model.assertSettled();
    }, {
      serverEnvironment: claude.serverEnvironment,
      prepareControllerWorkspace: prepareScriptWorkspace({ run_chats: 'allow', send_message: 'allow', fork_chat: 'allow' }),
    });
  } finally {
    claude.dispose();
  }
}

test('work for a chat with more rights needs approval even when the rule allows it', async () => {
  await withToolTarget('script-more-rights', async (fixture, target, model) => {
    const { client } = fixture;
    const caller = fixture.newChatId();
    const run = directScriptRunner(fixture, caller, 'permission check');
    const decideWork = (decision: 'deny' | 'allow-once' | 'allow-session', recipient = target) => async () => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
      expect(approval.allowsSession).toBe(true);
      const details = approval.operation.details.join('\n');
      for (const text of [recipient, 'claude', 'default', 'bypassPermissions', 'Review changes', 'later messages']) {
        expect(details).toContain(text);
      }
      expect(details).toContain(fixture.executionDirs.project);
      expect(details).toContain('haiku');
      expect(details).toContain(client.executorId);
      await client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision });
    };
    const resume = `return resume_chat("${target}", "Review changes")`;
    const send = `return send_message(recipients="${target}", body="Review changes")`;
    for (const source of [resume, send]) {
      expect(await run(source, decideWork('deny'))).toMatchObject({ error: { code: 'USER_DENIED' } });
    }
    const fork = await run(`return fork_chat(chat_id="${target}", allow_handoff_fork=True)`);
    expect(fork.status).toBe('ok');
    const forkId = (fork.value as { chat_id: string }).chat_id;
    expect((await client.getChatSnapshot(forkId)).chat.permissionMode).toBe('bypassPermissions');
    expect(await run(resume.replace(target, forkId), decideWork('deny', forkId))).toMatchObject({ error: { code: 'USER_DENIED' } });
    const held = model.scriptHeldTurn([claudeText('Finished')]);
    const active = await client.runChat(liveClaudeRunRequest({
      chatId: target, command: 'Hold for steering', permissionMode: 'bypassPermissions',
    }));
    await withTimeout(held.requested, 30_000, () => 'Missing running turn');
    expect(await run(`return resume_chat("${target}", "Review changes", allow_steer=True)`, decideWork('deny')))
      .toMatchObject({ error: { code: 'USER_DENIED' } });
    held.release();
    await client.waitForTurnTerminal(target, active.turnId);
    model.scriptTurn([claudeText('Reviewed')]);
    const once = accepted(await run(resume, decideWork('allow-once')));
    await client.waitForTurnTerminal(target, once.turn_id);
    model.scriptTurn([claudeText('Reviewed')]);
    const session = accepted(await run(resume, decideWork('allow-session')));
    await client.waitForTurnTerminal(target, session.turn_id);
    model.scriptTurn([claudeText('Reviewed')]);
    const repeated = accepted(await run(resume.replace('Review changes', 'Review again')));
    await client.waitForTurnTerminal(target, repeated.turn_id);
    const child = accepted(await run('return start_child_chat("Prepare child review")'));
    await client.waitForTurnTerminal(child.chat_id, child.turn_id);
    await client.patch('/api/v1/chats/execution-settings', { chatId: child.chat_id, permissionMode: 'bypassPermissions' });
    const same = accepted(await run(`return resume_child_chat("${child.chat_id}", "Review changes")`));
    await client.waitForTurnTerminal(child.chat_id, same.turn_id);
    model.scriptTurn([claudeText('Limited review')]);
    const limited = accepted(await run(`return resume_chat("${target}", "Review changes", permission_mode="default")`));
    await client.waitForTurnTerminal(target, limited.turn_id);
    await setExecutorScriptRules(fixture, { send_message: 'ask' });
    const route = '/api/v1/chats/script-permissions';
    const afterIndex = client.markEvents();
    const delivery = model.scriptHeldTurn([claudeText('Review received')]);
    const ask = await run(send, async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
      expect(approval.operation.details.join(' ')).toContain('only this same message');
      await client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-session' });
    });
    expect(ask.status).toBe('ok');
    await withTimeout(delivery.requested, 30_000, () => 'Missing approved delivery');
    delivery.release();
    await client.waitForProcessing(target, false, { afterIndex });
    const snapshot = await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`);
    expect(snapshot.sessionGrants.some(grant => grant.operation.details.includes('Review changes'))).toBe(true);
  });
}, 180_000);

test('a default child can reply to a bypass parent without approval', async () => {
  await withToolTarget('script-parent-rights', async (fixture, parent, model) => {
    const { client, directAgents, fakeProviders: { openAi } } = fixture;
    const { agentId, provider } = directAgents.openAi;
    const options = scriptKeywords({
      agent_id: agentId, provider_id: provider.providerId, model: provider.model, permission_mode: 'default',
    });
    model.scriptTurn([claudeText(`<garcon-script>\nreturn start_child_chat("Prepare report", ${options})\n</garcon-script>`)]);
    const receipt = model.scriptHeldTurn([claudeText('Report requested')]);
    const turn = await client.runChat(liveClaudeRunRequest({
      chatId: parent, command: 'Delegate review', permissionMode: 'bypassPermissions',
    }));
    await client.waitForTurnTerminal(parent, turn.turnId);
    const response = await withTimeout(receipt.requested, 30_000, () => 'Missing delegation result');
    receipt.release();
    const child = accepted(resultFromModelInput(response.lastUserText));
    await client.waitForProcessing(parent, false);
    await client.waitForTurnTerminal(child.chat_id, child.turn_id);
    expect((await client.getChatSnapshot(child.chat_id)).chat.permissionMode).toBe('default');
    expect((await client.getChatSnapshot(parent)).chat.permissionMode).toBe('bypassPermissions');
    model.scriptTurn([claudeText('Report received')]);
    const reply = openAi.holdNext({ lastUserText: 'Send report' });
    const report = await client.runDirectChat({ chatId: child.chat_id, content: 'Send report', agent: directAgents.openAi });
    await withTimeout(reply.received, 15_000, () => 'Missing report turn');
    const result = await completeScript(fixture, child.chat_id, report.turnId, reply, 'return reply_parent("Review complete")');
    expect(result).toMatchObject({ status: 'ok', value: { delivery: 'started' } });
    await client.waitForTurnTerminal(parent, (result.value as Turn).turn_id);
  });
}, 90_000);

test('an approval for work with more permissions cannot survive a mode change', async () => {
  await withToolTarget('script-mode-change', async (fixture, target) => {
    const { client, executionDirs, directAgents, fakeProviders: { openAi } } = fixture;
    const input = { agent: directAgents.openAi, projectPath: executionDirs.project };
    await client.patch('/api/v1/chats/execution-settings', { chatId: target, permissionMode: 'manualBypass' });
    for (const lowerCaller of [true, false]) {
      const chatId = fixture.newChatId();
      const content = lowerCaller ? 'Lower caller' : 'Raise target';
      const request = openAi.holdNext({ lastUserText: content });
      const turn = await client.startChat({
        ...client.directStartRequest({ ...input, chatId, content }),
        permissionMode: 'acceptEdits',
      });
      await withTimeout(request.received, 15_000, () => 'Missing permission change request');
      const source = lowerCaller ? `return send_message("${target}", "Stale work")` : `return resume_chat("${target}", "Stale work")`;
      const result = await completeScript(fixture, chatId, turn.turnId, request, source, async () => {
        const route = '/api/v1/chats/script-permissions';
        const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
        await client.patch('/api/v1/chats/execution-settings', lowerCaller
          ? { chatId, permissionMode: 'default' } : { chatId: target, permissionMode: 'bypassPermissions' });
        await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
      });
      expect(result).toMatchObject({ status: 'error', effects: [] });
      expect(openAi.requests().some(request => request.lastUserText.includes('\nStale work\n'))).toBe(false);
    }
  });
}, 90_000);

test('a CLI turn needs approval to send work to a chat with more permissions', async () => {
  await withToolTarget('script-unattended-work', async (fixture, target, model) => {
    const { client, fakeProviders: { openAi }, directAgents: { openAi: agent } } = fixture;
    const caller = fixture.newChatId();
    const turn = await client.startChat({
      ...client.directStartRequest({ chatId: caller, content: 'Prepare review', projectPath: fixture.executionDirs.project, agent }),
      permissionMode: 'bypassPermissions',
    });
    await client.waitForTurnTerminal(caller, turn.turnId);
    const send = `send_message("${target}", "Review proposal")`;
    for (const [call, decision] of [
      [send, 'allow-session'],
      [send, null],
      [send.replace('Review proposal', 'Review again'), 'deny'],
      [`resume_chat("${target}", "Review proposal", permission_mode="bypassPermissions")`, 'deny'],
    ] as const) {
      const delivery = decision === 'deny' ? null : model.scriptHeldTurn([claudeText('Reviewed')]);
      const source = `<garcon-script>\nreturn ${call}\n</garcon-script>`;
      const request = openAi.holdNext({ lastUserText: source });
      const resumed = runCli(fixture, ['resume', caller, '--model', agent.provider.model, '--permissions', 'bypassPermissions', source]);
      await withTimeout(request.received, 15_000, () => 'Missing unattended request');
      const result = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      expect(request.releaseText(source)).toBe(true);
      if (decision) {
        await workflowDecision(client, caller, card => {
          expect(card.automaticTurn).toBe(true);
          expect(card.operation.details.join(' ')).toContain('only this same message');
        }, decision)();
      }
      const answer = await withTimeout(result.received, 15_000, () => 'Missing delivery result');
      expect(result.releaseText('Received.')).toBe(true);
      expect((await resumed).exitCode).toBe(0);
      await client.waitForProcessing(caller, false);
      const outcome = resultFromModelInput(answer.lastUserText);
      if (delivery) {
        expect(outcome.status).toBe('ok');
        await delivery.requested;
        delivery.release();
        await client.waitForProcessing(target, false);
      } else {
        expect(outcome).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
      }
    }
  }, true);
}, 90_000);

test('raising sender permissions and changing effort during an ordinary Ask does not refuse the message', async () => {
  await withIntegrationFixture('script-sender-effort', async fixture => {
    const { client, executionDirs, directAgents } = fixture;
    const caller = fixture.newChatId();
    const target = fixture.newChatId();
    const turn = await client.startDirectChat({
      chatId: target, content: 'Prepare review', agent: directAgents.openAi, projectPath: executionDirs.project,
    });
    await client.waitForTurnTerminal(target, turn.turnId);
    const run = directScriptRunner(fixture, caller, 'sender effort');
    const result = await run(`return send_message("${target}", "Review proposal")`, async () => {
      const route = '/api/v1/chats/script-permissions';
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
      await client.patch('/api/v1/chats/execution-settings', { chatId: caller, thinkingMode: 'high', permissionMode: 'bypassPermissions' });
      await client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-once' });
    });
    expect(result).toMatchObject({ status: 'ok', value: [{ chat_id: target }] });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ send_message: 'ask' }) });
}, 90_000);

test('explicit bypass from a direct agent asks for the selected tool agent', async () => {
  await withToolTarget('script-explicit-bypass', async (fixture, target) => {
    const { client, executionDirs, directAgents, fakeProviders: { openAi } } = fixture;
    const input = { agent: directAgents.openAi, projectPath: executionDirs.project };
    const direct = fixture.newChatId();
    const initial = await client.startDirectChat({ ...input, chatId: direct, content: 'Prepare handoff' });
    await client.waitForTurnTerminal(direct, initial.turnId);
    for (const recipient of [target, direct]) {
      const chatId = fixture.newChatId();
      const content = `Review with ${recipient}`;
      const request = openAi.holdNext({ lastUserText: content });
      const turn = await client.startChat({
        ...client.directStartRequest({ ...input, chatId, content }), permissionMode: 'bypassPermissions',
      });
      await withTimeout(request.received, 15_000, () => 'Missing direct caller');
      const handoff = recipient === direct ? ', agent_id="claude", model="haiku"' : '';
      const source = `return resume_chat("${recipient}", "Review proposal", permission_mode="bypassPermissions"${handoff})`;
      const result = await completeScript(fixture, chatId, turn.turnId, request, source, async () => {
        const route = '/api/v1/chats/script-permissions';
        const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
        const details = approval.operation.details.join('\n');
        expect(details).toContain('claude (counts as bypassPermissions)');
        expect(details).toContain('counts as default');
        await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'deny' });
      });
      expect(result).toMatchObject({ error: { code: 'USER_DENIED' } });
    }
  });
}, 90_000);

test('ordinary Ask cannot deliver after the sender loses permission to give work to the recipient', async () => {
  await withToolTarget('script-lower-sender', async (fixture, caller, model) => {
    const { client, directAgents, executionDirs } = fixture;
    const target = fixture.newChatId();
    const opened = await client.startDirectChat({
      chatId: target, content: 'Prepare review', agent: directAgents.openAi, projectPath: executionDirs.project,
    });
    await client.waitForTurnTerminal(target, opened.turnId);
    await setExecutorScriptRules(fixture, { send_message: 'ask' });
    model.scriptTurn([claudeText(`<garcon-script>\nreturn send_message("${target}", "Review proposal")\n</garcon-script>`)]);
    const receipt = model.scriptHeldTurn([claudeText('Review deferred')]);
    await client.runChat(liveClaudeRunRequest({ chatId: caller, command: 'Send review', permissionMode: 'bypassPermissions' }));
    const route = '/api/v1/chats/script-permissions';
    const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
    expect(approval.operation.details.join(' ')).not.toContain('more permissions');
    await client.patch('/api/v1/chats/execution-settings', { chatId: caller, permissionMode: 'plan' });
    await client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-once' });
    const answer = await withTimeout(receipt.requested, 30_000, () => 'Missing refusal');
    receipt.release();
    expect(resultFromModelInput(answer.lastUserText)).toMatchObject({ error: { code: 'DELIVERY_REFUSED' }, effects: [] });
  });
}, 90_000);

test('approvals distinguish two selected prompts with the same title', async () => {
  await withCliFixture('cli-alias-approval', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'approval');
    const route = '/api/v1/chats/script-permissions';
    const details: string[] = [];
    for (const alias of ['security', 'coverage']) {
      const { revision } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
      await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: revision,
        preamble: {
          title: 'Review', content: `Focus on ${alias}.`, enabled: false,
          scope: { type: 'global' }, snippetShortName: alias,
        },
      });
    }
    for (const alias of ['security', 'coverage']) {
      const result = await run(`return start_chat("Check", preambles=["${alias}"])`, async () => {
        const card = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
        details.push(card.operation.details.join('\n'));
        await client.post(`${route}/decision`, { chatId, approvalId: card.approvalId, decision: 'deny' });
      });
      expect(result).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    }
    expect(details[0]).not.toBe(details[1]);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'allow', run_chats: 'ask' }) });
});
