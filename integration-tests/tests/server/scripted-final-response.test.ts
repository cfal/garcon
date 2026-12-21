import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { cliConnectionArguments, spawnCli } from '../../support/cli-fixture.js';
import { expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import { parseGarconCommandResult, type AgentCommandOutcomeNoticeDetail } from '../../../contract/garcon-command-results.js';
import { escapeGarconXmlText } from '../../../contract/garcon-command-envelope.js';
import { CODEX_MODELS } from '../../../contract/models.js';
import type { StartChatCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { AgentRunFinishedMessage } from '../../../contract/ws-events.js';
import { withTimeout } from '../../support/deferred.js';
import { startupPhases } from '../../support/delegated-start-progress.js';
import { assistantContents } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { withCliFixture, type IntegrationFixtureOptions } from '../../support/cli-fixture.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedPiTestEnvironment, scriptedPiStartRequest } from '../../support/scripted-pi.js';
import { startScriptedOpenCodeTestEnvironment, scriptedOpenCodeStartRequest } from '../../support/scripted-opencode.js';

type ModelReply = { text: string; phase?: 'commentary' | 'final_answer' };
type ModelTurn = (input: string) => Promise<ModelReply>;

interface FinalResponseEnvironment {
  options: IntegrationFixtureOptions;
  start(input: { chatId: string; projectPath: string; command: string }): StartChatCommandRequest;
  turn(reply: ModelTurn): void;
  settled(): void;
  dispose(): void | Promise<void>;
}

async function environmentFor(agent: string): Promise<FinalResponseEnvironment> {
  if (agent === 'codex') {
    const model = CODEX_MODELS.DEFAULT;
    const environment = await startScriptedCodexTestEnvironment({ model });
    return { options: environment, start: (input) => ({ ...liveCodexStartRequest(input), model }),
      turn(reply) {
        environment.model.scriptTurn(async request => {
          const { text, phase } = await reply(request.lastUserText);
          const message = codexAssistantMessage(text);
          return phase === 'commentary'
            ? [{ ...message, phase }, codexExecCommandCall('synthetic_tool', 'printf synthetic')]
            : [phase ? { ...message, phase } : message];
        });
      }, settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
  }
  if (agent === 'claude') {
    const environment = await startScriptedClaudeTestEnvironment();
    return { options: environment, start: (input) => ({ ...liveClaudeStartRequest(input), model: 'haiku' }),
      turn(reply) {
        environment.model.scriptTurn(async request => {
          const { text, phase } = await reply(request.lastUserText);
          const message = claudeText(text);
          return phase === 'commentary'
            ? [message, claudeToolUse('synthetic_tool', 'Bash', { command: 'printf synthetic' })]
            : [message];
        });
      }, settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
  }
  const environment = agent === 'pi' ? startScriptedPiTestEnvironment() : startScriptedOpenCodeTestEnvironment();
  return { options: environment, start: agent === 'pi' ? scriptedPiStartRequest : scriptedOpenCodeStartRequest,
    turn(reply) {
      environment.model.scriptTurn(async request => {
        const { text, phase } = await reply(request.lastUserText);
        const message = chatCompletionsText(text);
        return phase === 'commentary'
          ? [message, chatCompletionsToolUse('synthetic_tool', 'bash', { command: 'printf synthetic' })]
          : [message];
      });
    }, settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
}

for (const agent of ['claude', 'codex', 'pi', 'opencode']) {
  (agent !== 'opencode' || process.platform === 'linux' ? test : test.skip)(`${agent} start and resume receipts contain only final text, including CLI wait`, async () => {
    const environment = await environmentFor(agent);
    try {
      await withCliFixture(`${agent}-final-response`, async (fixture) => {
        const chatId = fixture.newChatId();
        for (const mode of ['start', 'resume']) {
          const commentary = `Synthetic ${mode} progress.`;
          const final = `Synthetic ${mode} final part A.\n\nFinal part B.`;
          environment.turn(async () => ({ text: commentary, phase: 'commentary' }));
          environment.turn(async () => ({ text: final, phase: 'final_answer' }));
          const cursor = fixture.client.markEvents();
          const request = environment.start({ chatId, projectPath: fixture.executionDirs.project, command: `Synthetic ${mode} task.` });
          const accepted = mode === 'start' ? await fixture.client.startChat(request)
            : await fixture.client.runChat({ chatId, command: request.command, images: [],
              clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID() });
          if (!accepted.turnId) throw new Error('Missing accepted turn');
          await fixture.client.waitForTurnTerminal(chatId, accepted.turnId, { afterIndex: cursor, timeoutMs: 60_000 });
          const receipt = parseAgentTurnReceipt(await fixture.client.get(
            `/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${accepted.turnId}`,
          ));
          expect(receipt).toMatchObject({ state: 'completed', output: { availability: 'available', completeness: 'complete', text: final } });
          expect(receipt).not.toHaveProperty('output.assistantMessages');
          const transcript = assistantContents((await fixture.client.getMessages(chatId)).messages);
          expect(transcript).toContain(commentary);
          expect(transcript).toContain(final);
          for (const json of [false, true]) {
            const child = spawnCli([...cliConnectionArguments(fixture),
              'wait', chatId, '--turn', accepted.turnId, ...(json ? ['--json'] : [])], {
              cwd: fileURLToPath(new URL('../../..', import.meta.url)), stdout: 'pipe', stderr: 'pipe',
              env: cliEnvironment(),
            });
            const [exitCode, stdout, stderr] = await Promise.all([child.exited,
              new Response(child.stdout).text(), new Response(child.stderr).text()]);
            expect(stderr).toBe('');
            expect(exitCode).toBe(0);
            if (json) expect(JSON.parse(stdout)).toEqual(receipt);
            else expect(stdout).toBe(`chat id: ${chatId}\nturn id: ${accepted.turnId}\n${final}\n`);
          }
        }
        environment.settled();
      }, { ...environment.options, namedWorkspace: 'final-response' });
    } finally { await environment.dispose(); }
  }, 120_000);

  (agent !== 'opencode' || process.platform === 'linux' ? test : test.skip)(`${agent} markup start and resume return finals without commentary`, async () => {
    const environment = await environmentFor(agent);
    try {
      await withCliFixture(`${agent}-markup-final-response`, async (fixture) => {
        await setExecutorScriptRules(fixture, { start_chat: 'allow', resume_chat: 'allow', change_target: 'allow' });
        const parent = fixture.newChatId();
        const started = environment.start({
          chatId: parent, projectPath: fixture.executionDirs.project, command: 'Synthetic delegation request.',
        });
        let emission = Promise.withResolvers<string>();
        environment.turn(async () => ({ text: await emission.promise }));
        await fixture.client.startChat(started);
        let child = '';
        for (const mode of ['start', 'resume'] as const) {
          const final = `Synthetic ${mode} final A.\n\nSynthetic final B.`;
          const commentary = `Synthetic ${mode} progress excluded from the result.`;
          const childEvents = fixture.client.markEvents();
          const ack = Promise.withResolvers<AgentCommandOutcomeNoticeDetail>();
          const result = Promise.withResolvers<AgentCommandOutcomeNoticeDetail>();
          const next = Promise.withResolvers<string>();
          let childTurns = 0;
          const respond: ModelTurn = async input => {
            const offset = input.lastIndexOf(`<garcon-${mode}-agent-result `);
            const receipt = offset < 0 ? null : parseGarconCommandResult(input.slice(offset));
            if (receipt?.status === 'accepted') {
              ack.resolve(receipt);
              return { text: 'Synthetic acknowledgment observed.' };
            }
            if (receipt?.status === 'completed') {
              result.resolve(receipt);
              return { text: await next.promise };
            }
            if (++childTurns === 1) return { text: commentary, phase: 'commentary' };
            return { text: final, phase: 'final_answer' };
          };
          for (let i = 0; i < 4; i++) environment.turn(respond);
          emission.resolve(mode === 'start'
            ? `<garcon-start-agent ref="final-start" agent="${agent}" model="${escapeGarconXmlText(started.model)}" reasoning-effort="${started.thinkingMode}">Synthetic child task.</garcon-start-agent>`
            : `<garcon-resume-agent ref="final-resume" chat-id="${child}">Synthetic child follow-up.</garcon-resume-agent>`);
          const admission = await withTimeout(ack.promise, 60_000, () => 'Missing child admission');
          if (admission.status !== 'accepted') throw new Error('Missing child admission');
          expect(admission.type).toBe(`agent-${mode}-outcome`);
          expect(admission.ref).toBe(`final-${mode}`);
          if (mode === 'resume') expect(admission.chatId).toBe(child);
          child = admission.chatId;
          await fixture.client.waitForEvent((event): event is AgentRunFinishedMessage =>
            event.type === 'agent-run-finished' && event.chatId === child,
          'delegated child turn completed', { afterIndex: childEvents, timeoutMs: 60_000 });
          const terminal = await withTimeout(result.promise, 60_000, () => 'Missing child completion');
          expect(childTurns).toBe(2);
          expect(terminal).toMatchObject({ status: 'completed', type: admission.type, chatId: child, ref: admission.ref,
            requestViewId: admission.requestViewId, requestOrdinal: admission.requestOrdinal,
            output: { availability: 'available', completeness: 'complete', text: final } });
          const transcript = assistantContents((await fixture.client.getMessages(child)).messages);
          expect(transcript).toContain(commentary);
          expect(transcript).toContain(final);
          expect(await startupPhases(fixture, child)).toEqual(['preparing-context', 'starting-agent', 'started']);
          emission = next;
        }
        const cursor = fixture.client.markEvents();
        emission.resolve('Synthetic final results observed.');
        await fixture.client.waitForProcessing(parent, false, { afterIndex: cursor });
        environment.settled();
      }, environment.options);
    } finally { await environment.dispose(); }
  }, 120_000);
}
