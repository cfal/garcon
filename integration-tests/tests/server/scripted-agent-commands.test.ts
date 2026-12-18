import { admission, childResult, enableAgentScripts, script, scriptResult } from '../../support/agent-scripts.js';
import { describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { StartChatCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { CODEX_MODELS } from '../../../contract/models.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { claudeModelInputText, claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from '../../support/integration-fixture.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedPiTestEnvironment, scriptedPiStartRequest } from '../../support/scripted-pi.js';
import { startScriptedOpenCodeTestEnvironment, scriptedOpenCodeStartRequest, openCodeNativeSession, readOpenCodeSessionRows } from '../../support/scripted-opencode.js';
import { witnessPiScheduleResult } from '../../support/pi-schedule-result-witness.js';
import { PI_SCHEDULE_RESULT_TITLE, SERVER_TITLE_PLATFORM_LIMITS } from '../../support/server-suite-inventory.js';

type StartInput = { chatId: string; projectPath: string; command: string };
const heldTool = (path: string) => `while [ ! -f "${path}" ]; do sleep 0.05; done`;
interface ScriptedCommands {
  fixtureOptions: IntegrationFixtureOptions;
  startRequest(input: StartInput): StartChatCommandRequest;
  script(reply: (input: string, fullInput?: string) => string | Promise<string>): void;
  settled(): void;
  dispose(): void | Promise<void>;
}

async function environmentFor(
  agent: string,
  { commandGate, holdFirstResponseUntil }: {
    commandGate?: (output: string) => string | undefined;
    holdFirstResponseUntil?: Promise<void>;
  } = {},
): Promise<ScriptedCommands> {
  if (agent === 'codex') {
    const model = CODEX_MODELS.DEFAULT;
    const environment = await startScriptedCodexTestEnvironment({
      model, toolMode: commandGate ? 'direct' : undefined,
    });
    return {
      fixtureOptions: {
        ...environment,
        extraDiagnostics: () => ({ codexModelIssues: environment.model.issues() }),
      },
      startRequest: (input) => ({ ...liveCodexStartRequest({ ...input, permissionMode: 'bypassPermissions' }), model }),
      script: (reply) => environment.model.scriptTurn(async (request) => {
        const output = await reply(request.lastUserText);
        const gate = commandGate?.(output);
        const items = [codexAssistantMessage(output)];
        if (gate) items.push(codexExecCommandCall(
          `call_command_gate_${request.id}`,
          heldTool(gate),
        ));
        return items;
      }),
      settled: () => environment.model.assertSettled(),
      dispose: () => environment.dispose(),
    };
  }
  if (agent === 'claude') {
    const environment = await startScriptedClaudeTestEnvironment();
    let holdEndUntil = holdFirstResponseUntil;
    return { fixtureOptions: environment, startRequest: (input) => ({
      ...liveClaudeStartRequest({ ...input, permissionMode: commandGate ? 'bypassPermissions' : undefined }), model: 'haiku',
    }),
      script: (reply) => {
        environment.model.scriptTurn(async (request) => {
          const output = await reply(
            commandGate ? claudeModelInputText(request) : request.lastUserText,
            holdFirstResponseUntil ? claudeModelInputText(request) : undefined,
          );
          const gate = commandGate?.(output);
          return gate
            ? [claudeToolUse('toolu_schedule_release', 'Bash', { command: heldTool(gate) }), claudeText(output)]
            : [claudeText(output)];
        }, { holdEndUntil });
        holdEndUntil = undefined;
      },
      settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
  }
  throw new Error(`Unknown scripted provider: ${agent}`);
}

async function waitForOutcomes(fixture: IntegrationFixture, chatId: string, count: number, afterIndex: number) {
  const events = await fixture.client.waitForEventCount(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'script-outcome'),
    count, `${count} script outcomes`, { afterIndex, timeoutMs: 60_000 },
  );
  return events.flatMap(event => messagesOfType(event.messages, 'transcript-notice')
    .flatMap(notice => notice.detail?.type === 'script-outcome' ? [notice.detail] : []));
}

async function nativeResult(fixture: IntegrationFixture, chatId: string, opener: string) {
  const native = await openCodeNativeSession(fixture, chatId);
  const deadline = Date.now() + 10_000;
  do {
    const text = readOpenCodeSessionRows(native).parts.find(({ data }) =>
      typeof data.text === 'string' && data.text.startsWith(opener))?.data.text;
    if (typeof text === 'string') return text;
    await Bun.sleep(10);
  } while (Date.now() < deadline);
  throw new Error(`Missing native ${opener}`);
}

async function waitForFinishedAfterAnswer(fixture: IntegrationFixture, answer: ChatMessagesMessage, turnId?: string): Promise<void> {
  const options = { afterIndex: fixture.client.events().lastIndexOf(answer) + 1, timeoutMs: 15_000 };
  expect(await fixture.client.waitForTurnTerminal(answer.chatId, turnId, options))
    .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
  await fixture.client.waitForProcessing(answer.chatId, false, options);
}

describe('scripted provider agent commands', () => {
  for (const agent of ['pi', 'opencode'] as const) {
    (agent !== 'opencode' || process.platform === 'linux' ? test : test.skip)(`${agent} receives script admission during Bash and the queued child callback after the turn`, async () => {
      const pi = agent === 'pi' ? startScriptedPiTestEnvironment() : undefined;
      if (pi) pi.serverEnvironment.GARCON_LOG_LEVEL = 'debug';
      const environment = pi ?? startScriptedOpenCodeTestEnvironment();
      const paths: string[] = [];
      const command = script('return start_chat("Synthetic boundary child.", ref="boundary", notify=True)');
      const acknowledgment = Promise.withResolvers<string>();
      const gate = (index: number) => `touch "${paths[index]}.started"; while [ ! -f "${paths[index]}" ]; do sleep 0.05; done`;
      environment.model.scriptTurn(() => [chatCompletionsText(command), chatCompletionsToolUse('call_child_admission', 'bash', { command: gate(0) })]);
      const child = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic child answer with <text> & values.')]);
      environment.model.scriptTurn((request) => {
        acknowledgment.resolve(request.lastUserText);
        return [chatCompletionsText('Synthetic admission acknowledged.'), chatCompletionsToolUse('call_child_completion', 'bash', { command: gate(1) })];
      });
      environment.model.scriptTurn(request => {
        expect(request.lastUserText).not.toContain('<garcon-child-result>');
        return [chatCompletionsText('Synthetic parent finished.')];
      });
      const terminal = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic child completion acknowledged.')]);
      try {
        await withIntegrationFixture(`${agent}-child-result-boundaries`, async (fixture) => {
          await enableAgentScripts(fixture, { start_chat: 'allow' });
          const source = fixture.newChatId();
          paths.push(join(fixture.dirs.project, 'release-child-admission'), join(fixture.dirs.project, 'release-child-completion'));
          const cursor = fixture.client.markEvents();
          const request = { chatId: source, projectPath: fixture.dirs.project, command: 'Delegate the synthetic boundary task.' };
          const start = agent === 'pi' ? scriptedPiStartRequest(request) : scriptedOpenCodeStartRequest(request);
          const active = await fixture.client.startChat(start);
          const [notice] = await waitForOutcomes(fixture, source, 1, cursor);
          expect(notice?.status).toBe('ok');
          expect((await child.requested).lastUserText).toContain('Synthetic boundary child.');
          const stored = pi ? undefined : await nativeResult(fixture, source, '<garcon-script-result>');
          await writeFile(paths[0]!, 'release', 'utf8');
          const receipt = await acknowledgment.promise;
          if (stored) expect(receipt).toBe(stored);
          const accepted = admission(receipt, 'boundary');
          expect(notice).toMatchObject({ status: 'ok', requestViewId: accepted.requestViewId, requestOrdinal: accepted.requestOrdinal });
          const boundaryDeadline = Date.now() + 10_000;
          while (!await Bun.file(`${paths[1]}.started`).exists()) {
            if (Date.now() >= boundaryDeadline) throw new Error('Completion Bash boundary was not entered');
            await Bun.sleep(10);
          }
          child.release();
          const [, completion] = await waitForOutcomes(fixture, source, 2, cursor);
          expect(completion).toMatchObject({ status: 'ok', requestViewId: accepted.requestViewId, requestOrdinal: accepted.requestOrdinal });
          expect(fixture.client.eventsSince(cursor).some(event => event.type === 'agent-run-finished'
            && event.chatId === source && event.turnId === active.turnId)).toBe(false);
          await writeFile(paths[1]!, 'release', 'utf8');
          expect((await fixture.client.waitForTurnTerminal(source, active.turnId, { afterIndex: cursor, timeoutMs: 60_000 })).type).toBe('agent-run-finished');
          const delivered = (await terminal.requested).lastUserText;
          if (!pi) expect(delivered).toBe(await nativeResult(fixture, source, '<garcon-child-result>'));
          expect(childResult(delivered)).toMatchObject({ ...accepted, status: 'completed',
            output: { availability: 'available', text: 'Synthetic child answer with <text> & values.' } });
          const beforeCallback = fixture.client.markEvents();
          terminal.release();
          const callback = await fixture.client.waitForTurnTerminal(source, undefined, { afterIndex: beforeCallback, timeoutMs: 60_000 });
          expect(callback.type).toBe('agent-run-finished');
          expect(callback.turnId).not.toBe(active.turnId);
          const history = await fixture.client.getMessages(source);
          expect(userContents(history.messages)).toEqual([start.command]);
          expect(messagesOfType(history.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'script-outcome')).toHaveLength(2);
          environment.model.assertSettled();
        }, environment);
      } finally {
        for (const path of paths) await writeFile(path, 'release', 'utf8').catch(() => undefined);
        child.release(); terminal.release(); environment.dispose();
      }
    }, 120_000);
  }

  for (const agent of ['claude', 'codex']) {
    test(`${agent} reports exact snapshot-child results and repairs a malformed resume with literal prompts through its real binary`, async () => {
      const gates: string[] = [];
      const environment = await environmentFor(agent, { commandGate: agent === 'codex' ? (output) => {
        if (output.includes('return start_chat(')) return gates[0];
        if (output.includes('ref="followup"')) return gates[1];
      } : undefined });
      const admitted = Promise.withResolvers<void>();
      const resumed = Promise.withResolvers<void>();
      try {
        await withIntegrationFixture(`${agent}-scripted-child-results`, async (fixture) => {
          await enableAgentScripts(fixture, { start_chat: 'allow', copy_history: 'allow', resume_chat: 'allow' });
          await fixture.client.updateSettings({ features: { agentCommands: { tickets: false } } });
          gates.push(join(fixture.executionDirs.project, 'release-start-command'),
            join(fixture.executionDirs.project, 'release-resume-command'));
          const source = fixture.newChatId();
          const start = environment.startRequest({ chatId: source, projectPath: fixture.dirs.project, command: 'Delegate the synthetic discussion.' });
          const childPrompt = 'Inspect the copied synthetic discussion: List<String> && recovery-<chatId>; preserve &amp;.';
          const followup = 'Inspect the synthetic follow-up: List<String> && recovery-<chatId>; preserve &amp;.';
          let childId: string | undefined;
          const received: string[] = [];
          const command = script(`return start_chat(${JSON.stringify(childPrompt)}, ref="snapshot", copy_history=True, notify=True, title="Synthetic delegated review", agent_id="${agent}", model=${JSON.stringify(start.model)}, reasoning_effort="${start.thinkingMode}")`);
          environment.script(() => `Synthetic source context.\n${command}`);
          const cursor = fixture.client.markEvents();
          const respond = async (input: string) => {
            received.push(input);
            if (input.endsWith(childPrompt)) {
              expect(input).toContain('<carried-context version="3">');
              expect(input).toContain(start.command);
              expect(input).toContain('Synthetic source context.');
              expect(input.split(childPrompt)).toHaveLength(2);
              await admitted.promise;
              return 'Only the synthetic child answer.';
            }
            if (input.endsWith(followup)) {
              await resumed.promise;
              return 'Only the synthetic resumed answer.';
            }
            if (input.includes('<garcon-script-result>')) {
              const receipt = scriptResult(input);
              if (receipt.status === 'error') {
                expect(receipt).toMatchObject({ error: { code: 'SYNTAX' }, effects: [] });
                expect(received.filter(text => text.endsWith(followup))).toEqual([]);
                if (!childId) throw new Error('Missing child ID for explicit repair');
                return script(`return resume_chat("${childId}", ${JSON.stringify(followup)}, ref="followup", notify=True)`);
              }
              if (receipt.effects[0]?.ref === 'snapshot') {
                childId = admission(input, 'snapshot').chatId;
                admitted.resolve();
                await waitForOutcomes(fixture, source, 2, cursor);
              } else {
                if (!childId) throw new Error('Missing admitted child ID');
                expect(admission(input, 'followup', 'resume_chat').chatId).toBe(childId);
                resumed.resolve();
                await waitForOutcomes(fixture, source, 5, cursor);
              }
              return 'Synthetic admission observed.';
            }
            if (input.includes('<garcon-child-result>')) {
              const completed = childResult(input);
              expect(completed).toMatchObject({ status: 'completed', chatId: childId });
              if (completed.kind === 'start_chat') return script(`return resume_chat("${childId}", ${JSON.stringify(followup)}`);
              return 'Synthetic completion observed.';
            }
            throw new Error('Unexpected synthetic model input');
          };
          for (let i = 0; i < 7; i++) environment.script(respond);
          await fixture.client.startChat(start);
          if (agent === 'codex') {
            await waitForOutcomes(fixture, source, 1, cursor);
            await writeFile(gates[0]!, 'release', 'utf8');
            await waitForOutcomes(fixture, source, 4, cursor);
            await writeFile(gates[1]!, 'release', 'utf8');
          }
          const completed = await fixture.client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === source
              && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic completion observed.'),
            'exact resumed result observed', { afterIndex: cursor, timeoutMs: 90_000 },
          );
          const resumedAnswer = await fixture.client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId !== source
              && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Only the synthetic resumed answer.'),
            'resumed child answer', { afterIndex: cursor, timeoutMs: 15_000 },
          );
          await waitForFinishedAfterAnswer(fixture, resumedAnswer);
          await waitForFinishedAfterAnswer(fixture, completed);
          await fixture.client.ping();
          const history = await fixture.client.getMessages(source);
          expect(received.filter(input => input.endsWith(followup))).toHaveLength(1);
          const outcomes = messagesOfType(history.messages, 'transcript-notice').flatMap(notice =>
            notice.detail?.type === 'script-outcome' ? [notice.detail] : []);
          expect(outcomes.map(detail => detail.status)).toEqual(['ok', 'ok', 'error', 'ok', 'ok']);
          const receipts = received.filter(input => input.includes('<garcon-script-result>'));
          const callbacks = received.filter(input => input.includes('<garcon-child-result>'));
          expect(receipts).toHaveLength(3);
          expect(callbacks).toHaveLength(2);
          const accepted = admission(receipts[0]!, 'snapshot');
          const rejection = scriptResult(receipts[1]!);
          const resumedTurn = admission(receipts[2]!, 'followup', 'resume_chat');
          expect(outcomes.map(detail => detail.requestOrdinal)).toEqual([accepted.requestOrdinal, accepted.requestOrdinal,
            rejection.requestOrdinal, resumedTurn.requestOrdinal, resumedTurn.requestOrdinal]);
          expect(outcomes.every(detail => detail.requestViewId === history.transcriptViewId)).toBe(true);
          expect(outcomes[2]?.code).toBe('SYNTAX');
          expect(childResult(callbacks[0]!)).toMatchObject({ ...accepted, output: { availability: 'available', text: 'Only the synthetic child answer.' } });
          expect(childResult(callbacks[1]!)).toMatchObject({ ...resumedTurn, output: { availability: 'available', text: 'Only the synthetic resumed answer.' } });
          expect((await fixture.client.getChatSnapshot(accepted.chatId)).chat.title).toBe('Synthetic delegated review');
          expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.parentChatId)
            .toEqual(source);
          expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.lineage)
            .toMatchObject({ sourceChatId: source, kind: 'fork', transcriptViewId: history.transcriptViewId, ordinal: expect.any(Number) });
          expect(userContents(history.messages)).toEqual([start.command]);
          expect(userContents((await fixture.client.getMessages(accepted.chatId)).messages)).toEqual([start.command, childPrompt, followup]);
          environment.settled();
        }, {
          ...environment.fixtureOptions,
          serverEnvironment: {
            ...environment.fixtureOptions.serverEnvironment,
            GARCON_LOG_LEVEL: 'debug',
          },
        });
      } finally {
        for (const path of gates) await writeFile(path, 'release', 'utf8').catch(() => undefined);
        admitted.resolve(); resumed.resolve(); await environment.dispose();
      }
    }, 120_000);
  }

  for (const [agent, createsChild] of [['claude', true], ['codex', true], ['claude', false], ['codex', false]] as const) {
    for (const selection of createsChild ? ['explicit', 'inherited', 'model-only'] : ['explicit']) {
      test(`${agent} accepts ${createsChild ? 'a child start' : 'a schedule'} with ${selection} selection and receives its private result through its real binary`, async () => {
        const holdScheduleTurn = !createsChild && (agent === 'claude' || agent === 'codex');
        const holdCommandTurn = holdScheduleTurn || (agent === 'codex' && createsChild && selection === 'explicit');
        const claudeCommandEnd = agent === 'claude' && createsChild ? Promise.withResolvers<void>() : undefined;
        const commandPrefix = '<garcon-script>';
        let commandGate: string | undefined;
        const environment = await environmentFor(agent, {
          commandGate: holdCommandTurn ? (output) => output.startsWith(commandPrefix) ? commandGate : undefined : undefined,
          holdFirstResponseUntil: claudeCommandEnd?.promise,
        });
        try {
          await withIntegrationFixture(`${agent}-scripted-agent-commands`, async (fixture) => {
            await enableAgentScripts(
              fixture,
              createsChild ? { start_chat: 'allow' } : { schedule: 'allow', manage_schedules: 'allow' },
              { allowWorkspaceReads: !createsChild },
            );
            const source = fixture.newChatId();
            if (holdCommandTurn) {
              commandGate = join(fixture.executionDirs.project, createsChild ? 'release-child-start-command' : 'release-schedule-command');
            }
            const start = environment.startRequest({ chatId: source, projectPath: fixture.dirs.project, command: 'Issue the synthetic command.' });
            const childPrompt = 'Independent synthetic child task.';
            let selectionOptions;
            if (selection === 'explicit') {
              selectionOptions = { agent_id: agent, model: start.model, reasoning_effort: start.thinkingMode };
            } else if (selection === 'model-only') {
              selectionOptions = { model: start.model };
            } else {
              selectionOptions = {};
            }
            const command = createsChild
              ? script(`return start_chat(${JSON.stringify(childPrompt)}, **${JSON.stringify({ ref: 'task', ...selectionOptions })})`)
              : script('return create_schedule(every="5m", busy="skip")');
            const received: { input: string; fullInput: string }[] = [];
            environment.script(() => command);
            const reply = (input: string, fullInput = input) => {
              received.push({ input, fullInput });
              return input.includes(childPrompt) ? 'Synthetic child complete.' : 'Synthetic result acknowledged.';
            };
            environment.script(reply);
            if (createsChild) environment.script(reply);
            const cursor = fixture.client.markEvents();
            const active = await fixture.client.startChat(start);
            if (claudeCommandEnd) {
              await waitForOutcomes(fixture, source, 1, cursor);
              claudeCommandEnd.resolve();
            } else if (commandGate) {
              await waitForOutcomes(fixture, source, 1, cursor);
              await writeFile(commandGate, 'release', 'utf8');
            }
            const acknowledgment = await fixture.client.waitForEvent(
              (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === source
                && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic result acknowledged.'),
              'private action result acknowledged', { afterIndex: cursor, timeoutMs: 90_000 },
            );
            if (createsChild) {
              const childAnswer = await fixture.client.waitForEvent(
                (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId !== source
                  && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic child complete.'),
                'independent child completed', { afterIndex: cursor, timeoutMs: 90_000 },
              );
              await waitForFinishedAfterAnswer(fixture, childAnswer);
              await waitForFinishedAfterAnswer(fixture, acknowledgment, holdCommandTurn || claudeCommandEnd ? active.turnId : undefined);
            }
            const transcript = await fixture.client.getMessages(source);
            expect(userContents(transcript.messages)).toEqual([start.command]);
            const outcomes = transcript.messages.filter(({ message }) => message.type === 'transcript-notice'
              && message.detail?.type === 'script-outcome');
            expect(outcomes).toHaveLength(1);
            const outcomeRow = outcomes[0]!;
            const outcome = outcomeRow.message.type === 'transcript-notice' ? outcomeRow.message.detail : null;
            if (outcome?.type !== 'script-outcome' || outcome.status !== 'ok') throw new Error('Missing script outcome');
            const deliveries = received.map(({ fullInput }) => fullInput).filter(input => input.includes('<garcon-script-result>'));
            expect(deliveries).toHaveLength(1);
            expect(deliveries[0]!.split('<garcon-script-result>')).toHaveLength(2);
            if (!claudeCommandEnd && !(agent === 'claude' && holdScheduleTurn)) expect(deliveries[0]).toEndWith('</garcon-script-result>');
            const result = scriptResult(deliveries[0]!);
            expect(result).toMatchObject({ status: 'ok', requestOrdinal: outcome.requestOrdinal, requestViewId: outcome.requestViewId,
              effects: [createsChild ? { kind: 'start_chat', status: 'accepted' } : { kind: 'workspace', operation: 'create_schedule', status: 'accepted' }] });
            if (claudeCommandEnd) expect(deliveries[0]).toContain(start.command);
            expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-script');
            if (createsChild) {
              const chats = await fixture.client.listChats();
              const child = chats.sessions.find((chat) => chat.id !== source);
              expect(chats.sessions).toHaveLength(2);
              expect(result.effects[0]).toMatchObject({ ref: 'task', chatId: child?.id });
              expect(child?.parentChatId).toEqual(source);
              expect(child).toMatchObject({
                agentId: start.agentId, model: start.model, apiProviderId: null, modelEndpointId: null, modelProtocol: null,
                thinkingMode: start.thinkingMode, permissionMode: start.permissionMode,
              });
              expect(received.some(({ input }) => input.endsWith(childPrompt))).toBe(true);
              expect(userContents((await fixture.client.getMessages(child!.id)).messages)).toEqual([childPrompt]);
              await fixture.client.ping();
              if (claudeCommandEnd) {
                const answerRow = acknowledgment.messages.find(({ message }) =>
                  message.type === 'assistant-message' && message.content === 'Synthetic result acknowledged.');
                expect(answerRow!.ordinal).toBeGreaterThan(outcomeRow.ordinal);
                expect(fixture.client.events().slice(cursor).filter((event) =>
                  (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === source,
                )).toMatchObject([{ type: 'agent-run-finished', turnId: active.turnId, outcome: 'finished' }]);
              }
            } else {
              expect((await fixture.client.getScheduledPrompts()).prompts).toMatchObject([{
                id: (result.value as { schedule_id?: unknown })?.schedule_id, target: { type: 'existing-chat', chatId: source, busyBehavior: 'skip' },
                schedule: { intervalMinutes: 5 }, prompt: '<garcon-schedule-action />',
              }]);
            }
            if (holdScheduleTurn) {
              const afterIndex = fixture.client.events().lastIndexOf(acknowledgment) + 1;
              expect((await fixture.client.waitForTurnTerminal(source, active.turnId, { afterIndex })).type)
                .toBe('agent-run-finished');
              await fixture.client.waitForProcessing(source, false, { afterIndex });
              await fixture.client.ping();
            }
            environment.settled();
          }, holdCommandTurn || claudeCommandEnd ? {
            ...environment.fixtureOptions,
            serverEnvironment: { ...environment.fixtureOptions.serverEnvironment, GARCON_LOG_LEVEL: 'debug' },
          } : environment.fixtureOptions);
        } finally {
          claudeCommandEnd?.resolve();
          if (commandGate) await writeFile(commandGate, 'release', 'utf8').catch(() => undefined);
          await environment.dispose();
        }
      }, 120_000);
    }
  }

  (process.platform === SERVER_TITLE_PLATFORM_LIMITS[PI_SCHEDULE_RESULT_TITLE].platform ? test : test.skip)(
    PI_SCHEDULE_RESULT_TITLE, witnessPiScheduleResult, 120_000,
  );

  (process.platform === 'linux' ? test : test.skip)('opencode accepts a schedule and consumes its result at an active tool boundary', async () => {
    const environment = startScriptedOpenCodeTestEnvironment();
    let releasePath = '';
    environment.model.scriptTurn(() => [
      chatCompletionsText('<garcon-script>return create_schedule(every="5m", busy="skip")</garcon-script>'),
      chatCompletionsToolUse('call_schedule_gate', 'bash', {
        command: `while [ ! -f "${releasePath}" ]; do sleep 0.05; done`,
      }),
    ]);
    const held = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic result acknowledged.')]);
    try {
      await withIntegrationFixture('opencode-scripted-agent-commands', async (fixture) => {
        await enableAgentScripts(fixture, { schedule: 'allow', manage_schedules: 'allow' }, { allowWorkspaceReads: true });
        const chatId = fixture.newChatId();
        releasePath = join(fixture.dirs.project, 'release-schedule-tool');
        const cursor = fixture.client.markEvents();
        const start = scriptedOpenCodeStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'Issue the synthetic command.' });
        const active = await fixture.client.startChat(start);
        const event = await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'script-outcome'),
          'schedule creation outcome', { afterIndex: cursor, timeoutMs: 60_000 },
        );
        const outcome = messagesOfType(event.messages, 'transcript-notice').find((notice) => notice.detail?.type === 'script-outcome')?.detail;
        if (outcome?.type !== 'script-outcome' || outcome.status !== 'ok') throw new Error('Schedule was not created');
        const result = await nativeResult(fixture, chatId, '<garcon-script-result>');
        const receipt = scriptResult(result);
        expect(receipt).toMatchObject({ status: 'ok', requestOrdinal: outcome.requestOrdinal, requestViewId: outcome.requestViewId,
          effects: [{ kind: 'workspace', operation: 'create_schedule', status: 'accepted' }] });
        await writeFile(releasePath, 'release', 'utf8');
        expect((await held.requested).lastUserText).toBe(result);
        held.release();
        await fixture.client.waitForTurnTerminal(chatId, active.turnId, { afterIndex: cursor, timeoutMs: 60_000 });
        const transcript = await fixture.client.getMessages(chatId);
        expect(userContents(transcript.messages)).toEqual([start.command]);
        expect(messagesOfType(transcript.messages, 'assistant-message').map((message) => message.content)).toContain('Synthetic result acknowledged.');
        expect(messagesOfType(transcript.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'script-outcome')).toHaveLength(1);
        expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-script');
        expect((await fixture.client.getScheduledPrompts()).prompts).toMatchObject([{
          id: (receipt.value as { schedule_id?: unknown })?.schedule_id,
          target: { type: 'existing-chat', chatId, busyBehavior: 'skip' },
          schedule: { intervalMinutes: 5 }, prompt: '<garcon-schedule-action />',
        }]);
        environment.model.assertSettled();
      }, environment);
    } finally {
      if (releasePath) await writeFile(releasePath, 'release', 'utf8').catch(() => undefined);
      held.release();
      environment.dispose();
    }
  }, 120_000);
});
