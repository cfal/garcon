import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { userContents } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { cliConnectionArguments, spawnCli, withCliFixture } from '../../support/cli-fixture.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));
const WORKSPACE = 'cli-scripted-steer';

function runCli(arguments_: string[]): Promise<{
  exitCode: number;
  stdout: string;
  stderr: string;
}> {
  const child = spawnCli(arguments_, {
    cwd: REPO_ROOT,
    env: cliEnvironment(),
    stdout: 'pipe',
    stderr: 'pipe',
  });
  return Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]).then(([exitCode, stdout, stderr]) => ({ exitCode, stdout, stderr }));
}

describe('scripted Codex CLI steering', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test('resume-async --allow-steer steers the active Codex turn exactly once', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const firstPrompt = marker('CLI_FIRST_PROMPT');
    const steerPrompt = marker('CLI_STEER_PROMPT');
    const firstReply = marker('CLI_FIRST_REPLY');
    const steeredReply = marker('CLI_STEERED_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(firstReply)]);
    testEnvironment.model.scriptTurn([codexAssistantMessage(steeredReply)]);

    await withCliFixture('garcon-cli-scripted-steer', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: firstPrompt,
        permissionMode: 'bypassPermissions',
      }));
      const firstTurnId = first.turnId;
      if (!firstTurnId) throw new Error('Scripted Codex start did not return a turn identity.');
      await held.requested;

      const resume = [...cliConnectionArguments(fixture), 'resume-async', chatId];
      let releaseCursor: number;
      try {
        const steered = await runCli([
          ...resume, '--allow-steer',
          '--message-title', 'Steer context',
          '--color', '0EA5E9,7dd3fc',
          '--collapsible',
          steerPrompt,
        ]);
        expect(steered, steered.stderr).toEqual({
          exitCode: 0,
          stderr: '',
          stdout: `chat id: ${chatId}\ndelivery: steer\nturn id: ${firstTurnId}\n`,
        });

        const busy = await runCli([...resume, marker('CLI_WITHOUT_STEER')]);
        expect(busy, busy.stderr).toMatchObject({ exitCode: 3, stdout: '' });
        expect(busy.stderr).toContain('HTTP 409, SESSION_BUSY');

        const chatsAfter = await fixture.client.listChats();
        expect(chatsAfter.sessions.find((chat) => chat.id === chatId)?.tags).not.toContain('cli');
        releaseCursor = fixture.client.markEvents();
      } finally {
        held.release();
      }
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, firstTurnId, {
        afterIndex: firstCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      if (fixture.client.executorId !== 'local') {
        await fixture.client.waitForProcessing(chatId, false, {
          afterIndex: releaseCursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        const requestCursor = testEnvironment.model.markRequests();
        const idle = await runCli([...resume, '--allow-steer', marker('CLI_IDLE_BYPASS')]);
        expect(idle, idle.stderr).toMatchObject({ exitCode: 2, stdout: '' });
        expect(idle.stderr).toContain('HTTP 422, EXPLICIT_BYPASS_REQUIRED');
        expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        expect(testEnvironment.model.requestsSince(requestCursor)).toEqual([]);
      }

      const requests = testEnvironment.model.requests();
      const steeredRequest = requests.at(-1);
      if (!steeredRequest) throw new Error('Codex did not make a steered model request.');
      expect(steeredRequest.lastUserText).toContain(steerPrompt);
      expect(JSON.stringify(steeredRequest.body)).not.toContain('Steer context');
      expect(JSON.stringify(steeredRequest.body)).not.toContain('"presentation"');
      expect(requests.filter((request) => request.lastUserText.includes(steerPrompt)))
        .toHaveLength(1);

      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([firstPrompt, steerPrompt]);
      expect(transcript.messages.find((entry) => (
        entry.message.type === 'user-message' && entry.message.content === steerPrompt
      ))?.message).toMatchObject({
        presentation: {
          origin: 'cli',
          style: 'custom',
          customStyle: { lightAccent: '#0ea5e9', darkAccent: '#7dd3fc' },
          title: 'Steer context',
          disclosure: 'collapsed',
        },
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
      namedWorkspace: WORKSPACE,
    });
  }, 120_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLI_CODEX_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
