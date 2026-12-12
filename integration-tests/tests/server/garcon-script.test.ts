import { expect, test } from 'bun:test';
import { access, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { runCli } from '../../support/cli-fixture.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeModelInputText, claudeText } from '../../support/fake-claude-model.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { FakeOpenAiServer } from '../../support/fake-openai-server.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

function resultFromModelInput(input: string): Record<string, unknown> {
  const result = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(input);
  if (!result) throw new Error('The next model turn did not receive a script result');
  return JSON.parse(result[1]);
}

async function enableScripts({ workspace }: { workspace: string }): Promise<void> {
  await seedCurrentWorkspace(workspace);
  await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
    scriptPermissions: {
      scriptsEnabled: true,
      scriptDefaults: {},
      localScriptLimits: { allowWorkspaceReads: false },
      cliDefaults: { rules: {}, scope: 'this-executor' },
    },
  }));
}

async function waitForApproval(read: () => Promise<ChatScriptPolicySnapshot>) {
  const end = Date.now() + 10_000;
  do {
    const pending = (await read()).approval;
    if (pending) return pending;
    await Bun.sleep(25);
  } while (Date.now() < end);
  throw new Error('Missing approval for the synthetic operation');
}

test('browser direct, queued and handoff prompts can Ask; private CLI prompts cannot', async () => {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    const codex = await startScriptedCodexTestEnvironment();
    try {
      await withIntegrationFixture('garcon-script-browser-origin', async (fixture) => {
        const { client } = fixture;
        const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
        const marker = catalog.preambles.find(({ title }) => title === 'Garcon: Script (overlap)');
        if (!marker) throw new Error('The overlap preamble was not installed');
        const target = (await client.listAgentCatalog()).agents.find(({ id }) => id === 'codex');
        if (!target) throw new Error('The scripted handoff target is unavailable');
        const route = '/api/v1/chats/script-permissions';
        const script = '<garcon-script>return schedule({after="60m",body="Synthetic future prompt"})</garcon-script>';

        for (const surface of ['direct', 'queued', 'handoff', 'cli'] as const) {
          const chatId = fixture.newChatId();
          const prompt = `Synthetic ${surface} schedule request.`;
          const initialReply = [claudeText('Synthetic initial reply.')];
          const held = surface === 'queued' ? claude.model.scriptHeldTurn(initialReply) : null;
          if (!held) claude.model.scriptTurn(initialReply);
          const started = await client.startChat({
            ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Open the synthetic chat.' }),
            model: 'haiku', orderedPreambleIds: [],
          });
          let queued: { entryId: string; pauseId: string } | undefined;
          if (held) {
            try {
              await held.requested;
              const { entryId, status } = await client.enqueueNew(chatId, prompt);
              expect(status).toBe('accepted');
              const { control: { queue } } = await client.pauseQueue(chatId);
              expect(queue.entries).toMatchObject([{ id: entryId, kind: 'turn', content: prompt }]);
              if (queue.pause?.kind !== 'manual') throw new Error('The pending synthetic entry was not paused');
              queued = { entryId, pauseId: queue.pause.id };
            } finally {
              held.release();
            }
          }
          expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
          await client.waitForProcessing(chatId, false);
          const { selection, transcriptViewId } = await client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${chatId}`);
          await client.put('/api/v1/chats/preambles', {
            chatId, transcriptViewId, expectedRevision: selection.revision,
            clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds: [marker.id],
          });
          const cursor = client.markEvents();
          const finished = `Synthetic ${surface} receipt seen.`;
          let modelInput: string | undefined;
          let result: Record<string, unknown> | undefined;
          if (surface === 'handoff') {
            codex.model.scriptTurn((request) => {
              modelInput = request.lastUserText;
              return [codexAssistantMessage(script)];
            });
            codex.model.scriptTurn((request) => {
              result = resultFromModelInput(request.lastUserText);
              return [codexAssistantMessage(finished)];
            });
          } else {
            claude.model.scriptTurn((request) => {
              modelInput = claudeModelInputText(request);
              return [claudeText(script)];
            });
            claude.model.scriptTurn((request) => {
              result = resultFromModelInput(request.lastUserText);
              return [claudeText(finished)];
            });
          }

          switch (surface) {
            case 'direct':
              await client.runChat({ ...liveClaudeRunRequest({ chatId, command: prompt }), model: 'haiku' });
              break;
            case 'queued': {
              if (!queued) throw new Error('Missing the paused browser queue entry');
              await client.resumeQueue(chatId, queued.pauseId);
              break;
            }
            case 'handoff': {
              const source = (await client.listChats()).sessions.find(({ id }) => id === chatId);
              if (!source) throw new Error('Missing synthetic handoff source');
              await client.runChat({
                clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), chatId, command: prompt,
                handoff: {
                  expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
                  target: {
                    agentId: target.id, model: target.defaultModel, permissionMode: 'bypassPermissions',
                    thinkingMode: 'low', agentSettings: target.defaultSettings,
                  },
                },
              });
              break;
            }
            case 'cli': {
              const cli = await runCli(fixture, ['resume-async', chatId, '--json', prompt], 'controller');
              expect(cli).toMatchObject({ exitCode: 0 });
              expect(JSON.parse(cli.stdout)).toMatchObject({
                command: 'resume-async', delivery: 'new-turn', receipt: { chatId, status: 'accepted' },
              });
              break;
            }
          }

          const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
          if (surface !== 'cli') {
            const approval = await waitForApproval(read);
            expect(approval.operation.summary).toBe('Schedule a prompt in this chat');
            expect(modelInput).toContain('return schedule');
            await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'deny' });
          }
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
              && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === finished),
            `${surface} model receives correlated refusal`, { afterIndex: cursor },
          );
          expect(result).toMatchObject({
            status: 'error', error: { function: 'schedule', code: surface === 'cli' ? 'PERMISSION_DENIED' : 'USER_DENIED' },
            effects: [],
          });
          expect(modelInput).toContain(prompt);
          if (queued) {
            const { queue } = await client.getExecutionControl(chatId);
            expect(queue.entries).toHaveLength(0);
            expect(queue.recentlyDispatched).toContainEqual(expect.objectContaining({ entryId: queued.entryId }));
          }
          if (surface === 'cli') {
            expect(modelInput).not.toContain('return schedule');
            expect((await read()).approval ?? null).toBeNull();
          }
        }
        expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
        claude.model.assertSettled();
        codex.model.assertSettled();
      }, {
        prepareControllerWorkspace: enableScripts,
        prepareWorkspace: codex.prepareWorkspace,
        serverEnvironment: { ...claude.serverEnvironment, ...codex.serverEnvironment },
      });
    } finally {
      await codex.dispose();
    }
  } finally {
    claude.dispose();
  }
}, 120_000);

test('committed assistant script returns its captured chat ID to the next provider input', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-chat-id', async (fixture) => {
      const chatId = fixture.newChatId();
      const eventIndex = fixture.client.markEvents();
      environment.model.scriptTurn([claudeText('<garcon-script>return chat_id()</garcon-script>')]);
      let result: Record<string, unknown> | undefined;
      environment.model.scriptTurn((request) => {
        result = resultFromModelInput(claudeModelInputText(request));
        return [claudeText('Synthetic script result received.')];
      });
      const started = await fixture.client.startChat({
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Return the chat identifier.' }),
        model: 'haiku',
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      const event = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'transcript-notice'
            && message.detail?.type === 'script-outcome'),
        'correlated script outcome', { afterIndex: eventIndex },
      );
      const notice = event.messages.find(({ message }) => message.type === 'transcript-notice'
        && message.detail?.type === 'script-outcome')?.message;
      if (notice?.type !== 'transcript-notice' || notice.detail?.type !== 'script-outcome') {
        throw new Error('Missing script outcome notice');
      }
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content.includes('Synthetic script result received.')),
        'script follow-up assistant response', { afterIndex: eventIndex },
      );
      expect(result).toEqual({
        requestViewId: notice.detail.requestViewId,
        requestOrdinal: notice.detail.requestOrdinal,
        status: 'ok',
        value: chatId,
        effects: [],
        persistStatus: 'unchanged',
      });
      expect(notice.detail).toMatchObject({ status: 'ok', effectCount: 0 });
      expect(environment.model.requests()).toHaveLength(2);
      environment.model.assertSettled();
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareControllerWorkspace: enableScripts,
    });
  } finally {
    environment.dispose();
  }
}, 90_000);

const cases = [
  { name: 'fallthrough', source: 'local answer = 1', value: undefined },
  { name: 'nil', source: 'return nil', value: null },
  { name: 'false', source: 'return false', value: false },
  { name: 'arity', source: 'persist.synthetic = true\nreturn 1, 2', code: 'RESULT_ARITY' },
  { name: 'syntax', source: 'persist.synthetic = true\nreturn (', code: 'LUA_SYNTAX' },
] as const;

for (const sample of cases) {
  test(`script ${sample.name} preserves result and state semantics`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    try {
      await withIntegrationFixture(`garcon-script-${sample.name}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([claudeText(`<garcon-script>\n${sample.source}\n</garcon-script>`)]);
        let actual: Record<string, unknown> | undefined;
        const expectedFollowUp = !('value' in sample) || sample.value !== undefined;
        if (expectedFollowUp) environment.model.scriptTurn((request) => {
          actual = resultFromModelInput(claudeModelInputText(request));
          return [claudeText('Synthetic result received.')];
        });
        const accepted = await fixture.client.startChat({
          ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Evaluate the synthetic expression.' }),
          model: 'haiku',
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, accepted.turnId)).type).toBe('agent-run-finished');
        const event = await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'script-outcome'),
          'script outcome', { afterIndex: cursor },
        );
        const notice = event.messages.find(({ message }) => message.type === 'transcript-notice'
          && message.detail?.type === 'script-outcome')?.message;
        if (notice?.type !== 'transcript-notice' || notice.detail?.type !== 'script-outcome') {
          throw new Error('Missing script outcome notice');
        }
        expect(notice.detail.effectCount).toBe(0);
        if (expectedFollowUp) {
          await fixture.client.waitForEvent(
            (next): next is ChatMessagesMessage => next.type === 'chat-messages' && next.chatId === chatId
              && next.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic result received.'),
            'script model response', { afterIndex: cursor },
          );
          expect(actual).toMatchObject({
            requestViewId: notice.detail.requestViewId,
            requestOrdinal: notice.detail.requestOrdinal,
            effects: [],
          });
          if ('code' in sample) {
            expect(actual).toMatchObject({ status: 'error', error: { code: sample.code }, persistStatus: 'discarded' });
            expect(actual).not.toHaveProperty('value');
          } else {
            expect(actual).toMatchObject({ status: 'ok', value: sample.value, persistStatus: 'unchanged' });
          }
        }
        expect(environment.model.requests()).toHaveLength(expectedFollowUp ? 2 : 1);
        const path = join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'script_state.json');
        expect(await rejectionOf(access(path))).toMatchObject({ code: 'ENOENT' });
        environment.model.assertSettled();
      }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: enableScripts });
    } finally {
      environment.dispose();
    }
  }, 90_000);
}

test('deleting a direct child requires separate approval and cannot use a session grant', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-child-delete', async (fixture) => {
      const parent = fixture.newChatId();
      const child = fixture.newChatId();
      const start = async (chatId: string, parentChatId?: string) => {
        environment.model.scriptTurn([claudeText('Synthetic chat initialized.')]);
        const started = await fixture.client.startChat({
          ...liveClaudeStartRequest({
            chatId, projectPath: fixture.executionDirs.project, command: 'Initialize the synthetic chat.',
          }),
          model: 'haiku',
          parentChatId,
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      };
      await start(parent);
      await start(child, parent);
      const route = '/api/v1/chats/script-permissions';
      const policy = () => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`);
      const decide = (approvalId: string, decision: 'deny' | 'allow-once') =>
        fixture.client.post<ChatScriptPolicySnapshot>(`${route}/decision`, { chatId: parent, approvalId, decision });
      const remove = async (decision: 'deny' | 'allow-once') => {
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([claudeText(
          `<garcon-script>return stop_agent("${child}", {remove=true})</garcon-script>`,
        )]);
        let reply: Record<string, unknown> | undefined;
        environment.model.scriptTurn((request) => {
          reply = resultFromModelInput(request.lastUserText);
          return [claudeText('Synthetic deletion receipt received.')];
        });
        const turn = await fixture.client.runChat({
          ...liveClaudeRunRequest({ chatId: parent, command: 'Attempt to remove the child.' }),
          model: 'haiku',
        });
        await fixture.client.waitForTurnTerminal(parent, turn.turnId);
        const pending = await waitForApproval(policy);
        expect(pending.allowsSession).toBe(false);
        expect(pending.operation.details.join('\n')).toContain(child);
        expect((await fixture.client.listChats()).sessions.some(({ id }) => id === child)).toBe(true);
        await decide(pending.approvalId, decision);
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
            && event.messages.some(({ message }) => message.type === 'assistant-message'
              && message.content === 'Synthetic deletion receipt received.'),
          'scripted model receives deletion result', { afterIndex: cursor },
        );
        await fixture.client.waitForEvent(
          (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished'
            && event.chatId === parent && event.turnId !== turn.turnId,
          'scripted deletion result turn settled', { afterIndex: cursor },
        );
        return reply;
      };
      expect(await remove('deny')).toMatchObject({
        status: 'error', error: { code: 'USER_DENIED', function: 'stop_agent' }, effects: [],
      });
      expect(await remove('allow-once')).toMatchObject({
        status: 'ok', effects: [{ kind: 'stop_agent', chatId: child, status: 'accepted', removed: true }],
      });
      expect((await fixture.client.listChats()).sessions.some(({ id }) => id === child)).toBe(false);
      expect(environment.model.requests()).toHaveLength(6);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: enableScripts });
  } finally {
    environment.dispose();
  }
}, 90_000);

test('legacy scheduling uses the script approval and still returns a legacy receipt', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-legacy-approval', async (fixture) => {
      const chatId = fixture.newChatId();
      const route = '/api/v1/chats/script-permissions';
      const cursor = fixture.client.markEvents();
      environment.model.scriptTurn([claudeText('<garcon-schedule in="60m">Synthetic future prompt.</garcon-schedule>')]);
      let input: string | undefined;
      environment.model.scriptTurn((request) => {
        input = claudeModelInputText(request);
        return [claudeText('Synthetic schedule receipt received.')];
      });
      const turn = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Request the synthetic schedule.',
        }),
        model: 'haiku',
      });
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      const pending = await waitForApproval(() =>
        fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      expect(pending.operation.summary).toBe('Schedule a prompt in this chat');
      expect(pending.operation.details.join('\n')).toContain('Synthetic future prompt.');
      expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(0);
      await fixture.client.post(`${route}/decision`, { chatId, approvalId: pending.approvalId, decision: 'allow-once' });
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content === 'Synthetic schedule receipt received.'),
        'scripted model receives legacy schedule result', { afterIndex: cursor },
      );
      expect(input).toMatch(/<garcon-schedule-result [^>]*status="created"/u);
      expect(input).not.toContain('<garcon-script-result>');
      expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(1);
      expect(environment.model.requests()).toHaveLength(2);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: async (dirs) => {
      await seedCurrentWorkspace(dirs.workspace);
      await writeFile(join(dirs.workspace, 'project-settings.json'), JSON.stringify({
        features: { agentCommands: { schedule: false } },
        scriptPermissions: {
          scriptsEnabled: true,
          scriptDefaults: {},
          localScriptLimits: { allowWorkspaceReads: false },
          cliDefaults: { rules: {}, scope: 'this-executor' },
        },
      }));
    } });
  } finally {
    environment.dispose();
  }
}, 90_000);

test.each(['provider', 'agent'] as const)('Lua delegation gates a cross-%s route through ChangeTarget', async (change) => {
  const alternate = change === 'provider' ? FakeOpenAiServer.start() : undefined;
  try {
    await withIntegrationFixture(`garcon-script-change-${change}`, async (fixture) => {
      const { client, directAgents, fakeProviders, executionDirs } = fixture;
      const parentModel = fakeProviders.openAi;
      const childModel = alternate ?? fakeProviders.openAiResponses;
      const target = alternate
        ? { ...directAgents.openAi, provider: await client.createOpenAiProvider(alternate.baseUrl) }
        : directAgents.openAiResponses;
      const route = '/api/v1/chats/script-permissions';

      for (const decision of ['deny', 'allow-once', 'widen'] as const) {
        if (decision === 'widen' && change !== 'agent') continue;
        const chatIds = async () => (await client.listChats()).sessions.map(({ id }) => id).sort();
        const existing = await chatIds();
        const parent = fixture.newChatId();
        const prompt = `Evaluate synthetic ${change} delegation (${decision}).`;
        const childPrompt = `Synthetic ${change} child task (${decision}).`;
        const ref = `change-${change}-${decision}`;
        const mode = decision === 'widen' ? 'bypassPermissions' : 'default';
        const request = parentModel.holdNext({ lastUserText: prompt });
        const followUp = parentModel.holdNext({ matchesLastUserText: (text) => text.startsWith('<garcon-script-result>') });
        const cursor = client.markEvents();
        const started = await client.startDirectChat({
          chatId: parent, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        expect((await request.received).body.model).toBe(directAgents.openAi.provider.model);
        const script = [
          '<garcon-script>',
          `return start_agent({prompt="${childPrompt}", agent_id="${target.agentId}",`,
          `  provider_id="${target.provider.providerId}", model="${target.provider.model}",`,
          `  permission_mode="${mode}", ref="${ref}"})`,
          '</garcon-script>',
        ].join('\n');
        expect(request.releaseText(script)).toBe(true);
        expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');

        const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`);
        const children = async () => (await client.listChats()).sessions.filter(({ parentChatId }) => parentChatId === parent);
        const expectNoLaunch = async () => {
          expect(await chatIds()).toEqual([...existing, parent].sort());
          for (const model of [parentModel, childModel]) {
            expect(model.requests().filter(({ lastUserText }) => lastUserText === childPrompt)).toEqual([]);
          }
        };
        if (decision !== 'widen') {
          const approval = await waitForApproval(read);
          const { effective } = await read();
          expect(effective.start_agent.value).toBe('allow');
          expect(effective.change_target.value).toBe('ask');
          expect(approval.operation.summary).toBe('Start a delegated child');
          expect(approval.operation.details).toEqual(expect.arrayContaining([
            `${target.agentId} on ${client.executorId}`, `${target.provider.model} / default`, childPrompt,
          ]));
          await expectNoLaunch();
          await client.post(`${route}/decision`, { chatId: parent, approvalId: approval.approvalId, decision });
        }

        const receipt = await withTimeout(followUp.received, 15_000, () => `Missing script result for cross-${change} ${decision}`);
        const result = resultFromModelInput(receipt.lastUserText);
        const followUpCursor = client.markEvents();
        expect(followUp.releaseText('Synthetic delegation result received.')).toBe(true);
        expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: followUpCursor })).type).toBe('agent-run-finished');
        expect((await read()).approval).toBeNull();
        if (decision !== 'allow-once') {
          expect(result).toMatchObject({
            status: 'error', error: { function: 'start_agent', code: decision === 'deny' ? 'USER_DENIED' : 'PERMISSION_DENIED' },
            effects: [],
          });
          await expectNoLaunch();
          continue;
        }

        expect((await childModel.waitForRequest({ lastUserText: childPrompt })).body.model).toBe(target.provider.model);
        const delegated = await children();
        expect(delegated).toHaveLength(1);
        const child = delegated[0]!;
        expect(await chatIds()).toEqual([...existing, parent, child.id].sort());
        const { chat } = await client.getChatSnapshot(child.id);
        expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
        expect(chat).toMatchObject({
          agentId: target.agentId, apiProviderId: target.provider.providerId, modelEndpointId: target.provider.endpointId,
          modelProtocol: target.provider.protocol, model: target.provider.model, permissionMode: 'default',
        });
        const terminal = await client.waitForTurnTerminal(child.id, undefined, { afterIndex: cursor });
        expect(terminal.type).toBe('agent-run-finished');
        expect(result).toMatchObject({
          status: 'ok', value: { chat_id: child.id, turn_id: terminal.turnId },
          effects: [{ kind: 'start_agent', status: 'accepted', chatId: child.id, ref }],
        });
        expect(childModel.requests().filter(({ lastUserText }) => lastUserText === childPrompt)).toHaveLength(1);
        expect(parentModel.requests().some(({ lastUserText }) => lastUserText === childPrompt)).toBe(false);
      }
      alternate?.assertNoProtocolViolations();
    }, { prepareControllerWorkspace: enableScripts });
  } finally {
    alternate?.stop();
  }
}, 90_000);

for (const fork of [false, true]) {
  test(`a Plan script cannot start a bypass child (${fork ? 'snapshot' : 'fresh'})`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    try {
      await withIntegrationFixture(`garcon-script-no-widen-${fork}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([claudeText(
          `<garcon-script>return start_agent({prompt="Synthetic child work", fork=${fork}, permission_mode="bypassPermissions"})</garcon-script>`,
        )]);
        let result: Record<string, unknown> | undefined;
        environment.model.scriptTurn((request) => {
          result = resultFromModelInput(claudeModelInputText(request));
          return [claudeText('Synthetic refusal received.')];
        });
        const launch = await fixture.client.startChat({
          ...liveClaudeStartRequest({
            chatId, projectPath: fixture.executionDirs.project,
            command: 'Evaluate the synthetic delegation request.', permissionMode: 'plan',
          }),
          model: 'haiku',
        });
        await fixture.client.waitForTurnTerminal(chatId, launch.turnId);
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'assistant-message'
              && message.content === 'Synthetic refusal received.'),
          'scripted model receives permission refusal', { afterIndex: cursor },
        );
        expect(result).toMatchObject({
          status: 'error', error: { code: 'PERMISSION_DENIED', function: 'start_agent' }, effects: [],
        });
        const policy = await fixture.client.get<ChatScriptPolicySnapshot>(
          `/api/v1/chats/script-permissions?chatId=${chatId}`);
        expect(policy.approval).toBeNull();
        expect((await fixture.client.listChats()).sessions.map(({ id }) => id)).toEqual([chatId]);
        expect(environment.model.requests()).toHaveLength(2);
        environment.model.assertSettled();
      }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: enableScripts });
    } finally {
      environment.dispose();
    }
  }, 90_000);
}

test('reading children before delegation still commits state and delivers the child ID', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-read-then-start', async (fixture) => {
      const { client } = fixture;
      const parent = fixture.newChatId();
      const cursor = client.markEvents();
      const childPrompt = 'Review the synthetic task.';
      const reply = 'Synthetic child ID received.';
      environment.model.scriptTurn([claudeText([
        '<garcon-script>',
        'local prior = children()',
        'assert(#prior.items == 0)',
        `local child = start_agent {prompt="${childPrompt}", ref="review-child"}`,
        'persist.id = child.chat_id',
        'return child.chat_id',
        '</garcon-script>',
      ].join('\n'))]);
      let result: Record<string, unknown> | undefined;
      for (let index = 0; index < 2; index++) {
        environment.model.scriptTurn((request) => {
          if (request.lastUserText.includes('<garcon-script-result>')) {
            expect(result).toBeUndefined();
            result = resultFromModelInput(request.lastUserText);
            return [claudeText(reply)];
          }
          expect(request.lastUserText).toContain(childPrompt);
          return [claudeText('Synthetic review completed.')];
        });
      }
      const started = await client.startChat({
        ...liveClaudeStartRequest({
          chatId: parent, projectPath: fixture.executionDirs.project, command: 'Read the roster and delegate a synthetic review.',
        }),
        model: 'haiku',
      });
      expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');
      const delivered = await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === reply),
        'parent model acknowledges the child-ID result', { afterIndex: cursor },
      );
      const afterReply = client.events().lastIndexOf(delivered) + 1;
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: afterReply })).type).toBe('agent-run-finished');

      const sessions = (await client.listChats()).sessions;
      expect(sessions).toHaveLength(2);
      const child = sessions.find(({ parentChatId }) => parentChatId === parent);
      if (!child) throw new Error('Missing synthetic delegated child');
      const terminal = await client.waitForTurnTerminal(child.id, undefined, { afterIndex: cursor });
      expect(terminal.type).toBe('agent-run-finished');
      expect(result).toMatchObject({
        status: 'ok', value: child.id, persistStatus: 'committed',
        effects: [{ callIndex: 1, kind: 'start_agent', status: 'accepted', ref: 'review-child', chatId: child.id, turnId: terminal.turnId }],
      });
      const path = join(fixture.dirs.workspace, 'transcript-ledgers', parent, 'script_state.json');
      expect(JSON.parse(await readFile(path, 'utf8'))).toEqual({ version: 1, revision: 1, data: { id: child.id } });
      expect(environment.model.requests().filter(({ lastUserText }) => lastUserText.includes(childPrompt))).toHaveLength(1);
      expect(environment.model.requests()).toHaveLength(3);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: enableScripts });
  } finally {
    environment.dispose();
  }
}, 90_000);

test('a fast delegated child reports completion after the parent launch receipt', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-child-result', async (fixture) => {
      const parent = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const childPrompt = 'Finish the synthetic child work immediately.';
      environment.model.scriptTurn([claudeText(
        `<garcon-script>return start_agent({prompt="${childPrompt}", notify=true, ref="synthetic-child"})</garcon-script>`,
      )]);
      const observed: string[] = [];
      let parentReceipt: Record<string, unknown> | undefined;
      let childResult: Record<string, unknown> | undefined;
      for (let index = 0; index < 3; index++) {
        environment.model.scriptTurn((request) => {
          if (request.lastUserText.includes('<garcon-child-result>')) {
            const match = /<garcon-child-result>\s*(\{[^\n]*\})\s*<\/garcon-child-result>/u.exec(request.lastUserText);
            if (!match) throw new Error('Invalid child result in provider input');
            observed.push('completion');
            childResult = JSON.parse(match[1]);
            return [claudeText('Synthetic child callback received.')];
          }
          if (request.lastUserText.includes('<garcon-script-result>')) {
            observed.push('receipt');
            parentReceipt = resultFromModelInput(request.lastUserText);
            return [claudeText('Synthetic launch receipt received.')];
          }
          expect(request.lastUserText).toContain(childPrompt);
          observed.push('child');
          return [claudeText('Synthetic child finished.')];
        });
      }
      const accepted = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId: parent, projectPath: fixture.executionDirs.project, command: 'Start the synthetic child.',
        }),
        model: 'haiku',
      });
      await fixture.client.waitForTurnTerminal(parent, accepted.turnId);
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content === 'Synthetic child callback received.'),
        'scripted parent receives child callback', { afterIndex: cursor },
      );
      const child = (await fixture.client.listChats()).sessions.find(({ parentChatId }) => parentChatId === parent);
      if (!child) throw new Error('Delegated child was not registered');
      expect(parentReceipt).toMatchObject({
        status: 'ok', effects: [{ kind: 'start_agent', status: 'accepted', ref: 'synthetic-child', chatId: child.id }],
      });
      expect(childResult).toMatchObject({
        status: 'completed', ref: 'synthetic-child', chatId: child.id,
        output: { availability: 'available', text: 'Synthetic child finished.' },
      });
      expect(observed.filter((kind) => kind !== 'child')).toEqual(['receipt', 'completion']);
      expect(observed.filter((kind) => kind === 'child')).toHaveLength(1);
      expect(environment.model.requests()).toHaveLength(4);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: enableScripts });
  } finally {
    environment.dispose();
  }
}, 90_000);
