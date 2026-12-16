import { admission, childResult, enableAgentScripts } from '../../support/agent-scripts.js';
import { cliConnectionArguments, spawnCli } from '../../support/cli-fixture.js';
import { expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import { CODEX_MODELS } from '../../../contract/models.js';
import type { StartChatCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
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

interface FinalResponseEnvironment {
  options: IntegrationFixtureOptions;
  start(input: { chatId: string; projectPath: string; command: string }): StartChatCommandRequest;
  script(commentary: string, final: string, onAdmission?: (input: string) => void): void;
  reply(response: (input: string) => string): void;
  settled(): void;
  dispose(): void | Promise<void>;
}

function scriptChild<T>(enqueue: (turn: (request: { lastUserText: string }) => Promise<T[]>) => void,
  text: (value: string) => T, progress: T[], onAdmission?: (input: string) => void) {
  if (!onAdmission) {
    enqueue(async () => progress);
    return;
  }
  const admitted = Promise.withResolvers<void>();
  const respond = async ({ lastUserText }: { lastUserText: string }) => {
    if (lastUserText.includes('<garcon-script-result>')) {
      onAdmission(lastUserText);
      admitted.resolve();
      return [text('Synthetic acknowledgment observed.')];
    }
    await admitted.promise;
    return progress;
  };
  enqueue(respond);
  enqueue(respond);
}

async function environmentFor(agent: string): Promise<FinalResponseEnvironment> {
  if (agent === 'codex') {
    const model = CODEX_MODELS.DEFAULT;
    const environment = await startScriptedCodexTestEnvironment({ model });
    return { options: environment, start: (input) => ({ ...liveCodexStartRequest(input), model }),
      reply: response => environment.model.scriptTurn(request => [codexAssistantMessage(response(request.lastUserText))]),
      script(commentary, final, onAdmission) {
        scriptChild(turn => environment.model.scriptTurn(turn), codexAssistantMessage, [{ ...codexAssistantMessage(commentary), phase: 'commentary' },
          codexExecCommandCall('synthetic_tool', 'printf synthetic')], onAdmission);
        environment.model.scriptTurn([{ ...codexAssistantMessage(final), phase: 'final_answer' }]);
      }, settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
  }
  if (agent === 'claude') {
    const environment = await startScriptedClaudeTestEnvironment();
    return { options: environment, start: (input) => ({ ...liveClaudeStartRequest(input), model: 'haiku' }),
      reply: response => environment.model.scriptTurn(request => [claudeText(response(request.lastUserText))]),
      script(commentary, final, onAdmission) {
        scriptChild(turn => environment.model.scriptTurn(turn), claudeText, [claudeText(commentary), claudeToolUse('synthetic_tool', 'Bash', { command: 'printf synthetic' })], onAdmission);
        environment.model.scriptTurn([claudeText(final)]);
      }, settled: () => environment.model.assertSettled(), dispose: () => environment.dispose() };
  }
  const environment = agent === 'pi' ? startScriptedPiTestEnvironment() : startScriptedOpenCodeTestEnvironment();
  return { options: environment, start: agent === 'pi' ? scriptedPiStartRequest : scriptedOpenCodeStartRequest,
    reply: response => environment.model.scriptTurn(request => [chatCompletionsText(response(request.lastUserText))]),
    script(commentary, final, onAdmission) {
      scriptChild(turn => environment.model.scriptTurn(turn), chatCompletionsText, [chatCompletionsText(commentary), chatCompletionsToolUse('synthetic_tool', 'bash', { command: 'printf synthetic' })], onAdmission);
      environment.model.scriptTurn([chatCompletionsText(final)]);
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
          environment.script(commentary, final);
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

  (agent !== 'opencode' || process.platform === 'linux' ? test : test.skip)(`${agent} script start and resume return finals without commentary`, async () => {
    const environment = await environmentFor(agent);
    let failure: unknown;
    try {
      await withCliFixture(`${agent}-script-final-response`, async (fixture) => {
        await enableAgentScripts(fixture, { start_chat: 'allow', resume_chat: 'allow' });
        const parent = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        environment.reply(() => '<garcon-script>return start_chat("Synthetic child task.", ref="final-start", notify=True)</garcon-script>');
        const turns: ReturnType<typeof admission>[] = [];
        for (const mode of ['start', 'resume']) {
          const final = `Synthetic ${mode} final A.\n\nSynthetic final B.`;
          const commentary = `Synthetic ${mode} progress excluded from the result.`;
          environment.script(commentary, final, input => {
            turns.push(admission(input, `final-${mode}`, `${mode}_chat`));
          });
          environment.reply(input => {
            const admitted = turns.at(-1);
            if (!admitted) throw new Error('Missing child admission');
            expect(childResult(input)).toMatchObject({ ...admitted, status: 'completed',
              output: { availability: 'available', completeness: 'complete', text: final } });
            return mode === 'start'
              ? `<garcon-script>return resume_chat("${admitted.chatId}", "Synthetic child follow-up.", ref="final-resume", notify=True)</garcon-script>`
              : 'Synthetic final results observed.';
          });
        }
        await fixture.client.startChat(environment.start({ chatId: parent, projectPath: fixture.executionDirs.project,
          command: 'Synthetic delegation request.' }));
        const answer = await fixture.client.waitForEvent((event): event is ChatMessagesMessage =>
          event.type === 'chat-messages' && event.chatId === parent && event.messages.some(({ message }) =>
            (message.type === 'assistant-message' && message.content === 'Synthetic final results observed.')
            || (message.type === 'transcript-notice' && message.detail?.type === 'script-outcome' && message.detail.status !== 'ok')),
        'final child callback acknowledged', { afterIndex: cursor, timeoutMs: 90_000 });
        expect(answer.messages.map(row => row.message)).toContainEqual(expect.objectContaining({
          type: 'assistant-message', content: 'Synthetic final results observed.',
        }));
        await fixture.client.waitForTurnTerminal(parent, undefined, { afterIndex: fixture.client.events().indexOf(answer) + 1 });
        expect(turns).toHaveLength(2);
        const child = turns[0]!.chatId;
        expect(turns[1]!.chatId).toBe(child);
        expect(turns[1]!.turnId).not.toBe(turns[0]!.turnId);
        const transcript = assistantContents((await fixture.client.getMessages(child)).messages);
        for (const mode of ['start', 'resume']) {
          expect(transcript).toContain(`Synthetic ${mode} progress excluded from the result.`);
          expect(transcript).toContain(`Synthetic ${mode} final A.\n\nSynthetic final B.`);
        }
        expect(await startupPhases(fixture, child)).toEqual(['preparing-context', 'starting-agent', 'started']);
        environment.settled();
      }, environment.options);
    } catch (error) {
      failure = error;
      throw error;
    } finally {
      try {
        await environment.dispose();
      } catch (cleanup) {
        if (!failure) throw cleanup;
        throw new AggregateError([failure, cleanup], 'Scripted delegation and fixture cleanup failed');
      }
    }
  }, 120_000);
}
