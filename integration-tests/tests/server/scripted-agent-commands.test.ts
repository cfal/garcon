import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { StartChatCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { AgentStartOutcomeNoticeDetail } from '../../../contract/garcon-agent-result.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { escapeGarconXmlText } from '../../../contract/garcon-command-envelope.js';
import { garconCommandResultContent } from '../../../contract/garcon-command-results.js';
import { parseGarconCommandRejection, type GarconCommandRejection } from '../../../contract/garcon-command-rejection.js';
import { CODEX_MODELS } from '../../../contract/models.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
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
import { executionBackend } from '../../support/execution-backend.js';
import { witnessPiResultBeforeSettlement, witnessPiScheduleResult } from '../../support/pi-schedule-result-witness.js';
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

async function childOutcome(fixture: IntegrationFixture, chatId: string, status: string, afterIndex: number): Promise<AgentStartOutcomeNoticeDetail> {
  const event = await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'transcript-notice'
        && message.detail?.type === 'agent-start-outcome' && message.detail.status === status),
    `child ${status} outcome`, { afterIndex, timeoutMs: 60_000 },
  );
  const detail = messagesOfType(event.messages, 'transcript-notice').find((notice) =>
    notice.detail?.type === 'agent-start-outcome' && notice.detail.status === status)?.detail;
  if (detail?.type !== 'agent-start-outcome') throw new Error('Missing child outcome');
  return detail;
}

async function waitForOutcome(fixture: IntegrationFixture, chatId: string, afterIndex: number,
  type: 'agent-start-outcome' | 'agent-resume-outcome' | 'agent-schedule-outcome',
  status: 'accepted' | 'completed' | 'created') {
  await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'transcript-notice'
        && message.detail?.type === type && message.detail.status === status),
    `${type} ${status}`, { afterIndex, timeoutMs: 60_000 },
  );
}

async function waitForFinishedAfterAnswer(fixture: IntegrationFixture, answer: ChatMessagesMessage, turnId?: string): Promise<void> {
  const options = { afterIndex: fixture.client.events().lastIndexOf(answer) + 1, timeoutMs: 15_000 };
  expect(await fixture.client.waitForTurnTerminal(answer.chatId, turnId, options))
    .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
  await fixture.client.waitForProcessing(answer.chatId, false, options);
}

describe('scripted provider agent commands', () => {
  test('Pi rejects a native-to-direct legacy start even with change_target allowed', async () => {
    const environment = startScriptedPiTestEnvironment();
    try {
      await withIntegrationFixture('pi-native-to-direct', async fixture => {
        await setExecutorScriptRules(fixture, { start_chat: 'allow', change_target: 'allow' });
        const source = fixture.newChatId();
        const target = fixture.directAgents.openAiResponses;
        const command = `<garcon-start-agent ref="blocked" agent="${target.agentId}" provider="${target.provider.providerId}" model="${target.provider.model}">Synthetic blocked child.</garcon-start-agent>`;
        environment.model.scriptTurn([chatCompletionsText(command)]);
        const reply = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic refusal acknowledged.')]);
        const cursor = fixture.client.markEvents();
        try {
          await fixture.client.startChat(scriptedPiStartRequest({
            chatId: source, projectPath: fixture.executionDirs.project, command: 'Request the synthetic provider switch.',
          }));
          const rejected = await childOutcome(fixture, source, 'rejected', cursor);
          expect(rejected).toMatchObject({ ref: 'blocked', reason: 'disabled' });
          const request = await withTimeout(reply.requested, 15_000, () =>
            `Pi did not request the legacy rejection follow-up for ${source} (ref blocked). Model requests received: ${environment.model.requests().length}.`);
          expect(request.lastUserText).toBe(garconCommandResultContent(rejected));
          const beforeReply = fixture.client.markEvents();
          reply.release();
          expect((await fixture.client.waitForTurnTerminal(source, undefined, { afterIndex: beforeReply })).type).toBe('agent-run-finished');
          expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([source]);
          expect(fixture.fakeProviders.openAiResponses.requests()).toHaveLength(0);
          environment.model.assertSettled();
        } finally {
          reply.release();
        }
      }, environment);
    } finally {
      environment.dispose();
    }
  }, 90_000);

  for (const agent of ['pi', 'opencode'] as const) {
    (agent !== 'opencode' || process.platform === 'linux' ? test : test.skip)(`${agent} receives child acknowledgment and completion at active Bash boundaries`, async () => {
      const pi = agent === 'pi' ? startScriptedPiTestEnvironment({ extensionSource: `
import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
export default function (pi) {
  pi.on('input', (event, ctx) => {
    if (event.source === 'rpc' && event.text.startsWith('<garcon-start-agent-result ')) {
      appendFileSync(join(ctx.cwd, 'child-inputs.jsonl'), JSON.stringify(event.text) + '\\n');
    }
  });
}
` }) : undefined;
      const environment = pi ?? startScriptedOpenCodeTestEnvironment();
      const paths: string[] = [];
      let command = '';
      const acknowledgment = Promise.withResolvers<string>();
      const gate = (index: number) => `touch "${paths[index]}.started"; while [ ! -f "${paths[index]}" ]; do sleep 0.05; done`;
      environment.model.scriptTurn(() => [chatCompletionsText(command), chatCompletionsToolUse('call_child_admission', 'bash', { command: gate(0) })]);
      const child = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic child answer with <text> & values.')]);
      environment.model.scriptTurn((request) => {
        acknowledgment.resolve(request.lastUserText);
        return [chatCompletionsText('Synthetic admission acknowledged.'), chatCompletionsToolUse('call_child_completion', 'bash', { command: gate(1) })];
      });
      const terminal = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic child completion acknowledged.')]);
      try {
        await withIntegrationFixture(`${agent}-child-result-boundaries`, async (fixture) => {
          await setExecutorScriptRules(fixture, { start_chat: 'allow' });
          const source = fixture.newChatId();
          paths.push(join(fixture.dirs.project, 'release-child-admission'), join(fixture.dirs.project, 'release-child-completion'));
          const childPrompt = 'Synthetic boundary child.';
          const cursor = fixture.client.markEvents();
          const request = { chatId: source, projectPath: fixture.dirs.project, command: 'Delegate the synthetic boundary task.' };
          const start = agent === 'pi' ? scriptedPiStartRequest(request) : scriptedOpenCodeStartRequest(request);
          command = `<garcon-start-agent ref="boundary" agent="${agent}" model="${escapeGarconXmlText(start.model)}" reasoning-effort="${start.thinkingMode}">${childPrompt}</garcon-start-agent>`;
          const active = await fixture.client.startChat(start);
          const native = agent === 'opencode' ? await openCodeNativeSession(fixture, source) : undefined;
          const waitForProviderInput = async (text: string) => {
            const deadline = Date.now() + 10_000;
            const inputs = join(fixture.dirs.project, 'child-inputs.jsonl');
            while (Date.now() < deadline) {
              if (native) {
                if (readOpenCodeSessionRows(native).parts.some(part => part.data.text === text)) return;
              } else if (await Bun.file(inputs).exists()) {
                if ((await Bun.file(inputs).text()).split('\n').includes(JSON.stringify(text))) return;
              }
              await Bun.sleep(10);
            }
            throw new Error(`${agent} did not receive the child result at the active tool boundary`);
          };
          const accepted = await childOutcome(fixture, source, 'accepted', cursor);
          if (accepted.status !== 'accepted') throw new Error('Missing boundary child admission');
          expect(accepted.ref).toBe('boundary');
          expect(accepted.chatId).toMatch(/^\d{16}$/u);
          expect((await child.requested).lastUserText).toBe(childPrompt);
          await waitForProviderInput(garconCommandResultContent(accepted));
          await writeFile(paths[0]!, 'release', 'utf8');
          expect(await acknowledgment.promise).toBe(garconCommandResultContent(accepted));
          const boundaryDeadline = Date.now() + 10_000;
          while (!await Bun.file(`${paths[1]}.started`).exists()) {
            if (Date.now() >= boundaryDeadline) throw new Error('Completion Bash boundary was not entered');
            await Bun.sleep(10);
          }
          child.release();
          const completed = await childOutcome(fixture, source, 'completed', cursor);
          expect(completed).toMatchObject({ output: { availability: 'available', text: 'Synthetic child answer with <text> & values.' } });
          expect(completed).toMatchObject({ ref: 'boundary', chatId: accepted.chatId });
          await waitForProviderInput(garconCommandResultContent(completed));
          await writeFile(paths[1]!, 'release', 'utf8');
          expect((await terminal.requested).lastUserText).toBe(garconCommandResultContent(completed));
          terminal.release();
          expect((await fixture.client.waitForTurnTerminal(source, active.turnId, { afterIndex: cursor, timeoutMs: 60_000 })).type).toBe('agent-run-finished');
          const history = await fixture.client.getMessages(source);
          expect(userContents(history.messages)).toEqual([start.command]);
          expect(messagesOfType(history.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'agent-start-outcome')).toHaveLength(2);
          environment.model.assertSettled();
        }, environment);
      } finally {
        for (const path of paths) await writeFile(path, 'release', 'utf8').catch(() => undefined);
        child.release();
        terminal.release(); environment.dispose();
      }
    }, 120_000);
  }

  for (const agent of ['claude', 'codex']) {
    test(`${agent} reports exact snapshot-child results and repairs a malformed resume with literal prompts through its real binary`, async () => {
      const gates: string[] = [];
      const environment = await environmentFor(agent, { commandGate: agent === 'codex' ? (output) => {
        if (output.includes('<garcon-start-agent ')) return gates[0];
        if (output.includes('<garcon-resume-agent ref="followup"')) return gates[1];
      } : undefined });
      const admitted = Promise.withResolvers<void>();
      const resumed = Promise.withResolvers<void>();
      try {
        await withIntegrationFixture(`${agent}-scripted-child-results`, async (fixture) => {
          await setExecutorScriptRules(fixture, { start_chat: 'allow', resume_chat: 'allow', copy_history: 'allow', schedule: 'allow', change_target: 'allow' });
          await setExecutorScriptRules(fixture, { write_tickets: 'deny', read_tickets: 'deny' });
          gates.push(join(fixture.executionDirs.project, 'release-start-command'),
            join(fixture.executionDirs.project, 'release-resume-command'));
          const source = fixture.newChatId();
          const start = environment.startRequest({ chatId: source, projectPath: fixture.dirs.project, command: 'Delegate the synthetic discussion.' });
          const childPrompt = 'Inspect the copied synthetic discussion: List<String> && recovery-<chatId>; preserve &amp;.';
          const followup = 'Inspect the synthetic follow-up: List<String> && recovery-<chatId>; preserve &amp;.';
          let rejected: GarconCommandRejection | null = null;
          let childId: string | undefined;
          const received: string[] = [];
          const command = `<garcon-start-agent ref="snapshot" fork="true" title="Synthetic delegated review" agent="${agent}" model="${escapeGarconXmlText(start.model)}" reasoning-effort="${start.thinkingMode}">${childPrompt}</garcon-start-agent>`;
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
            if (input.includes('status="accepted"')) {
              if (input.includes('ref="snapshot"')) {
                admitted.resolve();
                await waitForOutcome(fixture, source, cursor, 'agent-start-outcome', 'completed');
              } else {
                resumed.resolve();
                await waitForOutcome(fixture, source, cursor, 'agent-resume-outcome', 'completed');
              }
              return 'Synthetic admission observed.';
            }
            if (input.includes('<garcon-start-agent-result') && input.includes('status="completed"')) {
              childId = /chat-id="([0-9]{16})"/.exec(input)?.[1];
              if (!childId) throw new Error('Missing admitted child ID');
              return `<garcon-resume-agent chat-id="${childId}">${followup}</garcon-resume-agent>`;
            }
            if (input.includes('<garcon-command-rejected>')) {
              rejected = parseGarconCommandRejection(input.slice(input.indexOf('<garcon-command-rejected>')));
              expect(rejected?.issues).toEqual([{ command: 'resume-agent', reason: 'malformed', edge: 'leading' }]);
              expect(rejected?.message).toContain('Only ref, a 16-digit chat-id');
              expect(rejected?.message).toContain('Do not XML-escape the prompt');
              expect(received.filter((text) => text.endsWith(followup))).toEqual([]);
              if (!childId) throw new Error('Missing child ID for explicit repair');
              return `<garcon-resume-agent ref="followup" chat-id="${childId}">${followup}</garcon-resume-agent>`;
            }
            if (input.includes('<garcon-resume-agent-result') && input.includes('status="completed"')) return 'Synthetic completion observed.';
            throw new Error('Unexpected synthetic model input');
          };
          for (let i = 0; i < 7; i++) environment.script(respond);
          await fixture.client.startChat(start);
          if (agent === 'codex') {
            await childOutcome(fixture, source, 'accepted', cursor);
            await writeFile(gates[0]!, 'release', 'utf8');
            await waitForOutcome(fixture, source, cursor, 'agent-resume-outcome', 'accepted');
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
          const rejection = rejected as GarconCommandRejection | null;
          expect(rejection?.sourceViewId).toBe(history.transcriptViewId);
          const rejectionNotice = history.messages.find((row) => row.ordinal === rejection?.sourceOrdinal)?.message;
          expect(rejectionNotice?.type).toBe('transcript-notice');
          expect(rejectionNotice && 'content' in rejectionNotice ? rejectionNotice.content : '').toContain('Not executed.');
          expect(received.filter((input) => input.endsWith(followup))).toHaveLength(1);
          const outcomes = messagesOfType(history.messages, 'transcript-notice').flatMap((notice) =>
            notice.detail?.type === 'agent-start-outcome' || notice.detail?.type === 'agent-resume-outcome' ? [notice.detail] : []);
          expect(outcomes.map((detail) => [detail.type, detail.ref, detail.status])).toEqual([
            ['agent-start-outcome', 'snapshot', 'accepted'], ['agent-start-outcome', 'snapshot', 'completed'],
            ['agent-resume-outcome', 'followup', 'accepted'], ['agent-resume-outcome', 'followup', 'completed'],
          ]);
          for (const detail of outcomes) {
            const envelope = garconCommandResultContent(detail);
            expect(received.filter((input) => input.endsWith(envelope))).toHaveLength(1);
            expect(envelope).not.toContain('turn-id=');
          }
          expect(outcomes[1]).toMatchObject({ output: { availability: 'available', text: 'Only the synthetic child answer.' } });
          expect(outcomes[3]).toMatchObject({ output: { availability: 'available', text: 'Only the synthetic resumed answer.' } });
          const accepted = outcomes[0];
          if (accepted?.status !== 'accepted') throw new Error('Missing accepted child');
          expect((await fixture.client.getChatSnapshot(accepted.chatId)).chat.title).toBe('Synthetic delegated review');
          expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.parentChatId)
            .toEqual(source);
          expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === accepted.chatId)?.lineage)
            .toMatchObject({ sourceChatId: source, kind: 'fork', transcriptViewId: history.transcriptViewId, ordinal: expect.any(Number) });
          expect(userContents(history.messages)).toEqual([start.command]);
          expect(userContents((await fixture.client.getMessages(accepted.chatId)).messages)).toEqual([start.command, childPrompt, followup]);
          environment.settled();
        }, environment.fixtureOptions);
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
        const commandPrefix = createsChild ? '<garcon-start-agent ' : '<garcon-schedule ';
        let commandGate: string | undefined;
        const environment = await environmentFor(agent, {
          commandGate: holdCommandTurn ? (output) => output.startsWith(commandPrefix) ? commandGate : undefined : undefined,
          holdFirstResponseUntil: claudeCommandEnd?.promise,
        });
        try {
          await withIntegrationFixture(`${agent}-scripted-agent-commands`, async (fixture) => {
            await setExecutorScriptRules(fixture, createsChild
              ? { start_chat: 'allow', change_target: 'allow' }
              : { schedule: 'allow', manage_schedules: 'deny' });
            const source = fixture.newChatId();
            if (holdCommandTurn) {
              commandGate = join(fixture.executionDirs.project, createsChild ? 'release-child-start-command' : 'release-schedule-command');
            }
            const start = environment.startRequest({ chatId: source, projectPath: fixture.dirs.project, command: 'Issue the synthetic command.' });
            const childPrompt = 'Independent synthetic child task.';
            let selectionAttributes = '';
            if (selection === 'explicit') selectionAttributes = `agent="${agent}" model="${escapeGarconXmlText(start.model)}" reasoning-effort="${start.thinkingMode}"`;
            else if (selection === 'model-only') selectionAttributes = `model="${escapeGarconXmlText(start.model)}"`;
            const command = createsChild
              ? `<garcon-start-agent ref="task" async="true" ${selectionAttributes}>${childPrompt}</garcon-start-agent>`
              : '<garcon-schedule every="5m" busy="skip" />';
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
              await childOutcome(fixture, source, 'accepted', cursor);
              claudeCommandEnd.resolve();
            } else if (commandGate) {
              if (createsChild) await childOutcome(fixture, source, 'accepted', cursor);
              else await waitForOutcome(fixture, source, cursor, 'agent-schedule-outcome', 'created');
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
              && message.detail?.type === (createsChild ? 'agent-start-outcome' : 'agent-schedule-outcome'));
            expect(outcomes).toHaveLength(1);
            const outcomeRow = outcomes[0]!;
            const outcome = outcomeRow.message.type === 'transcript-notice' ? outcomeRow.message.detail : null;
            expect(outcome).toMatchObject({ status: createsChild ? 'accepted' : 'created' });
            if (outcome?.type !== 'agent-start-outcome' && outcome?.type !== 'agent-schedule-outcome') throw new Error('Missing typed outcome');
            const result = garconCommandResultContent(outcome);
            const deliveries = received.map(({ fullInput }) => fullInput).filter((input) =>
              claudeCommandEnd || (agent === 'claude' && holdScheduleTurn)
              ? input.includes(result)
              : input.endsWith(result));
            expect(deliveries).toHaveLength(1);
            expect(deliveries[0]!.split(result)).toHaveLength(2);
            if (claudeCommandEnd) expect(deliveries[0]).toContain(start.command);
            expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-start-agent');
            expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-schedule');
            if (createsChild) {
              const chats = await fixture.client.listChats();
              const child = chats.sessions.find((chat) => chat.id !== source);
              expect(chats.sessions).toHaveLength(2);
              expect(outcome).toMatchObject({ ref: 'task', chatId: child?.id });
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
                target: { type: 'existing-chat', chatId: source, busyBehavior: 'skip' },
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
          }, environment.fixtureOptions);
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

  (process.platform === 'linux' && executionBackend() !== 'local' ? test : test.skip)(
    'Pi queues a legacy schedule reply after final text and delivers it once on the next turn',
    witnessPiResultBeforeSettlement, 120_000,
  );

  (process.platform === 'linux' ? test : test.skip)('opencode accepts a schedule and consumes its result at an active tool boundary', async () => {
    const environment = startScriptedOpenCodeTestEnvironment();
    let releasePath = '';
    environment.model.scriptTurn(() => [
      chatCompletionsText('<garcon-schedule every="5m" busy="skip" />'),
      chatCompletionsToolUse('call_schedule_gate', 'bash', {
        command: `while [ ! -f "${releasePath}" ]; do sleep 0.05; done`,
      }),
    ]);
    const held = environment.model.scriptHeldTurn([chatCompletionsText('Synthetic result acknowledged.')]);
    try {
      await withIntegrationFixture('opencode-scripted-agent-commands', async (fixture) => {
        await setExecutorScriptRules(fixture, { schedule: 'allow', manage_schedules: 'deny' });
        const chatId = fixture.newChatId();
        releasePath = join(fixture.dirs.project, 'release-schedule-tool');
        const cursor = fixture.client.markEvents();
        const start = scriptedOpenCodeStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'Issue the synthetic command.' });
        const active = await fixture.client.startChat(start);
        const event = await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'agent-schedule-outcome'),
          'schedule creation outcome', { afterIndex: cursor, timeoutMs: 60_000 },
        );
        const outcome = messagesOfType(event.messages, 'transcript-notice').find((notice) => notice.detail?.type === 'agent-schedule-outcome')?.detail;
        if (outcome?.type !== 'agent-schedule-outcome' || outcome.status !== 'created') throw new Error('Schedule was not created');
        const result = garconCommandResultContent(outcome);
        const native = await openCodeNativeSession(fixture, chatId);
        const deadline = Date.now() + 10_000;
        while (!readOpenCodeSessionRows(native).parts.some((part) => part.data.text === result)) {
          if (Date.now() >= deadline) throw new Error('Result was not persisted before releasing the tool');
          await Bun.sleep(10);
        }
        await writeFile(releasePath, 'release', 'utf8');
        expect((await held.requested).lastUserText).toBe(result);
        held.release();
        await fixture.client.waitForTurnTerminal(chatId, active.turnId, { afterIndex: cursor, timeoutMs: 60_000 });
        const transcript = await fixture.client.getMessages(chatId);
        expect(userContents(transcript.messages)).toEqual([start.command]);
        expect(messagesOfType(transcript.messages, 'assistant-message').map((message) => message.content)).toContain('Synthetic result acknowledged.');
        expect(messagesOfType(transcript.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'agent-schedule-outcome')).toHaveLength(1);
        expect(JSON.stringify(transcript.messages)).not.toContain('<garcon-schedule');
        expect((await fixture.client.getScheduledPrompts()).prompts).toMatchObject([{
          id: outcome.scheduleId, target: { type: 'existing-chat', chatId, busyBehavior: 'skip' },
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
