import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { directScriptRunner, prepareScriptWorkspace, withScriptRow, resultFromModelInput, setExecutorScriptRules, waitForApproval, workflowDecision } from '../../support/garcon-script.js';
import { cliConnectionArguments, spawnCli } from '../../support/cli-fixture.js';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { messagesOfType } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import {
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import {
  type IntegrationFixture,
  withCliFixture,
} from '../../support/cli-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const PERMISSION_OCCURRENCE_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));
const CLI_PERMISSION_WORKSPACE = 'cli-permission-integration';

const REMOVAL_COMMAND = 'rmdir $GARCON_SCRIPTED_ROOT/$GARCON_SCRIPTED_CHILD';
const REMOVAL_ENVIRONMENT = {
  GARCON_SCRIPTED_ROOT: '.claude-scripted-removal',
  GARCON_SCRIPTED_CHILD: 'empty',
};

async function createRemovalTarget(fixture: IntegrationFixture): Promise<string> {
  const target = join(
    fixture.executionDirs.project,
    REMOVAL_ENVIRONMENT.GARCON_SCRIPTED_ROOT,
    REMOVAL_ENVIRONMENT.GARCON_SCRIPTED_CHILD,
  );
  await mkdir(target, { recursive: true });
  return target;
}

function scriptDatabaseQuestion(model: ScriptedClaudeTestEnvironment['model'], reply: string): void {
  model.scriptTurn([
    claudeToolUse('toolu_ask', 'AskUserQuestion', {
      questions: [{
        question: 'Which database?',
        header: 'Database',
        multiSelect: false,
        options: [
          { label: 'Postgres', description: '' },
          { label: 'SQLite', description: '' },
        ],
      }],
    }),
  ]);
  model.scriptTurn((request) => {
    expect(request.toolResults.find((result) => result.toolUseId === 'toolu_ask')?.content).toContain('Postgres');
    return [claudeText(reply)];
  });
}

async function runCli(
  fixture: IntegrationFixture,
  arguments_: readonly string[],
): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  const child = spawnCli([...cliConnectionArguments(fixture), ...arguments_], {
    cwd: REPO_ROOT,
    env: cliEnvironment({ HOME: fixture.executionDirs.home }),
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { exitCode, stdout, stderr };
}

describe('scripted Claude permissions', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  test('a script answers one pending agent request at a time after approval', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const output = '.script-denied-output';
    model.scriptTurn([claudeToolUse('toolu_pending', 'Bash', { command: `touch ${output}` })]);
    scriptDatabaseQuestion(model, marker('SCRIPT_REPLY'));
    await withCliFixture('script-answer-requests', async fixture => {
      const { client } = fixture;
      const target = fixture.newChatId();
      const caller = fixture.newChatId();
      const run = directScriptRunner(fixture, caller, 'answer request');
      const cursor = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: target, projectPath: fixture.executionDirs.project, command: marker('SCRIPT_REQUEST'),
      }));
      const wait = (type: string) => client.waitForTransientPermission(target,
        row => row.message.type === 'permission-request' && row.message.requestedTool.type === type,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      const approve = (expected: string) => async () => {
        const route = '/api/v1/chats/script-permissions';
        const card = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
        expect(card.allowsSession).toBe(false);
        expect(card.operation.details.join(' ')).toContain(expected);
        await client.post(`${route}/decision`, { chatId: caller, approvalId: card.approvalId, decision: 'allow-once' });
      };
      const pending = `chat_status(chat_id="${target}")["pending_requests"][0]`;
      await wait('bash-tool-use');
      const permission = await run(`return ${pending}`) as { value: { request_id: string } };
      expect(permission.value).toMatchObject({ kind: 'permission', input: expect.stringContaining(output) });
      const deny = `return answer_permission("${target}", "${permission.value.request_id}", "deny")`;
      expect(await run(deny, approve(output))).toMatchObject({ status: 'ok', value: { chat_id: target } });
      await wait('ask-user-question-tool-use');
      expect(await run(deny)).toMatchObject({ status: 'error', error: { code: 'REQUEST_UNAVAILABLE' } });
      expect(await run(`return ${pending}["questions"][0]`)).toMatchObject({
        status: 'ok', value: { free_text: false, notes: false },
      });
      const answer = [
        `r = ${pending}`,
        'q = r["questions"][0]',
        `return answer_question("${target}", r["request_id"], [{"question_id": q["question_id"], "option_ids": [q["options"][0]["option_id"]]}])`,
      ].join('\n');
      expect(await run(answer, approve('Postgres'))).toMatchObject({ status: 'ok', value: { chat_id: target } });
      expect((await client.waitForTurnTerminal(target, turn.turnId)).type).toBe('agent-run-finished');
      expect(existsSync(join(fixture.executionDirs.project, output))).toBe(false);
      model.assertSettled();
    }, { serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  }, 120_000);

  test('only Allow can answer a tool request too large for the approval card', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    model.scriptTurn([claudeToolUse('toolu_long', 'Bash', { command: 'touch .synthetic-long-request # ' + 'x'.repeat(3100) })]);
    model.scriptTurn([claudeText(marker('LONG_REPLY'))]);
    await withCliFixture('script-long-tool', async fixture => {
      const { client } = fixture;
      const target = fixture.newChatId();
      const caller = fixture.newChatId();
      const run = directScriptRunner(fixture, caller, 'long request');
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: target, projectPath: fixture.executionDirs.project, command: marker('LONG_REQUEST'),
      }));
      await client.waitForTransientPermission(target, () => true);
      const pending = await run(`return chat_status(chat_id="${target}")["pending_requests"][0]["request_id"]`);
      const answer = `return answer_permission("${target}", "${pending.value}", "deny")`;
      expect(await run(answer)).toMatchObject({
        status: 'error', effects: [], error: { code: 'REQUEST_UNAVAILABLE', message: expect.stringContaining('too large') },
      });
      expect((await client.get<ChatScriptPolicySnapshot>(`/api/v1/chats/script-permissions?chatId=${caller}`)).approval).toBeNull();
      await setExecutorScriptRules(fixture, { read_chats: 'allow', answer_requests: 'allow' });
      expect(await run(answer)).toMatchObject({ status: 'ok', value: { chat_id: target } });
      expect((await client.waitForTurnTerminal(target, turn.turnId)).type).toBe('agent-run-finished');
      model.assertSettled();
    }, { serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  }, 120_000);

  test('a script cannot answer itself, bypass policy, or override a decision during approval', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const output = '.script-stale-output';
    model.scriptTurn([claudeToolUse('toolu_stale', 'Bash', { command: `touch ${output}` })]);
    model.scriptTurn([claudeText(marker('STALE_REPLY'))]);
    await withCliFixture('script-request-guards', async fixture => {
      const { client, fakeProviders: { openAi } } = fixture;
      const target = fixture.newChatId();
      const caller = fixture.newChatId();
      const run = directScriptRunner(fixture, caller, 'request guards');
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: target, projectPath: fixture.executionDirs.project, command: marker('STALE_REQUEST'),
      }));
      const row = await client.waitForTransientPermission(target, () => true);
      const status = await run(`return chat_status(chat_id="${target}")["pending_requests"][0]["request_id"]`);
      expect(status.status).toBe('ok');
      const answer = (id: string) => `return answer_permission("${id}", "${status.value}", "allow")`;
      expect(await run(answer(caller))).toMatchObject({
        status: 'error', effects: [], error: { code: 'REQUEST_UNAVAILABLE', message: expect.stringContaining('calling chat') },
      });
      await setExecutorScriptRules(fixture, 'standard');
      expect(await run(answer(target))).toMatchObject({
        status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' },
      });
      await setExecutorScriptRules(fixture, 'privileged');
      const source = `<garcon-script>\n${answer(target)}\n</garcon-script>`;
      const request = openAi.holdNext({ lastUserText: source });
      const resumed = runCli(fixture, ['resume', caller, '--model', fixture.directAgents.openAi.provider.model, source]);
      await request.received;
      const receipt = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result') });
      expect(request.releaseText(source)).toBe(true);
      await workflowDecision(client, caller, undefined, 'deny')();
      expect(await withScriptRow(client, caller, resultFromModelInput((await receipt.received).lastUserText))).toMatchObject({
        status: 'error', error: { code: 'USER_DENIED' }, effects: [],
      });
      const cursor = client.markEvents();
      expect(receipt.releaseText('Received.')).toBe(true);
      expect((await resumed).exitCode).toBe(0);
      await client.waitForTurnTerminal(caller, undefined, { afterIndex: cursor });
      const route = '/api/v1/chats/script-permissions';
      const stale = await run(answer(target), async () => {
        const card = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
        expect(card.operation.details.join(' ')).toContain(output);
        const { transientFeed } = await client.getChatSnapshot(target, 0);
        expect(transientFeed.rows.map(r => r.permissionOccurrenceId)).toEqual([row.permissionOccurrenceId]);
        await client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId: target, permissionOccurrenceId: row.permissionOccurrenceId,
          allow: false, alwaysAllow: false,
          control: {
            serverInstanceId: transientFeed.serverInstanceId, chatId: target,
            runId: row.runId, permissionOccurrenceId: row.permissionOccurrenceId,
          },
        });
        expect((await client.waitForTurnTerminal(target, turn.turnId)).type).toBe('agent-run-finished');
        await client.post(`${route}/decision`, { chatId: caller, approvalId: card.approvalId, decision: 'allow-once' });
      });
      expect(stale).toMatchObject({ status: 'error', effects: [], error: { code: 'REQUEST_UNAVAILABLE' } });
      expect(existsSync(join(fixture.executionDirs.project, output))).toBe(false);
      model.assertSettled();
    }, { serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  }, 120_000);

  test('answers AskUserQuestion through the permission channel', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('ASK_PROMPT');
    const reply = marker('ASK_REPLY');
    scriptDatabaseQuestion(testEnvironment.model, reply);

    await withCliFixture('claude-scripted-permissions', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted AskUserQuestion permission request was not found.');
      }
      const permissionOccurrenceId = permission.message.permissionOccurrenceId;
      expect(permission.message.requestedTool.type).toBe('ask-user-question-tool-use');

      const control = {
        serverInstanceId: (await fixture.client.getChatSnapshot(chatId, 0))
          .transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId: permission.permissionOccurrenceId,
      };
      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        control: { ...control, serverInstanceId: crypto.randomUUID() },
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [{
            questionId: 'Which database?',
            selectedOptionIds: ['SQLite'],
          }],
        },
      }))).toMatchObject({
        status: 409,
        body: {
          errorCode: 'PERMISSION_NOT_ACTIONABLE',
          retryable: false,
        },
      });
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toEqual([]);

      const invalidDecision = await runCli(fixture, [
        'permission-answer', chatId, permissionOccurrenceId,
        '--answers', JSON.stringify([{
          questionId: 'Which database?',
          selectedOptionIds: ['Unknown database'],
        }]),
        '--run', control.runId,
        '--server-instance', control.serverInstanceId,
        '--json',
      ]);
      expect(invalidDecision).toMatchObject({ exitCode: 2, stdout: '' });
      expect(invalidDecision.stderr).toContain('unknown option ID');
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'permission-resolved',
      )).toEqual([]);

      const decision = await runCli(fixture, [
        'permission-answer', chatId, permissionOccurrenceId,
        '--answers', JSON.stringify([{
          questionId: 'Which database?',
          selectedOptionIds: ['Postgres'],
        }]),
        '--run', control.runId,
        '--server-instance', control.serverInstanceId,
        '--json',
      ]);
      expect(decision).toMatchObject({ exitCode: 0, stderr: '' });
      expect(JSON.parse(decision.stdout)).toMatchObject({
        commandType: 'permission-decision',
        chatId,
        status: 'accepted',
      });
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(transcript.messages.some((entry) =>
        entry.message.type === 'permission-resolved'
        && entry.message.permissionOccurrenceId === permissionOccurrenceId
        && entry.message.allowed)).toBe(true);
      testEnvironment.model.assertSettled();
    }, {
      namedWorkspace: CLI_PERMISSION_WORKSPACE,
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);

  test.each([{ alwaysAllow: false }, { alwaysAllow: true }])('executes Bash with alwaysAllow=$alwaysAllow', async ({ alwaysAllow }) => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('ALLOWED_BASH_PROMPT');
    const output = marker('ALLOWED_BASH_OUTPUT');
    const reply = marker('ALLOWED_BASH_REPLY');
    const outputName = '.claude-scripted-allowed-bash';
    const command = `printf %s ${output} > ${outputName} && cat ${outputName}`;
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_allowed_bash', 'Bash', { command }),
    ]);
    if (alwaysAllow) {
      testEnvironment.model.scriptTurn([
        claudeToolUse('toolu_allowed_bash_again', 'Bash', { command }),
      ]);
    }
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withCliFixture('claude-scripted-allowed-bash', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'bash-tool-use'
          && row.message.requestedTool.command === command,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted Bash permission request was not found.');
      }
      const permissionOccurrenceId = permission.message.permissionOccurrenceId;

      expect((await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: true,
        alwaysAllow,
      })).status).toBe('accepted');
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const transcript = await fixture.client.getMessages(chatId);
      const resolution = messagesOfType(transcript.messages, 'permission-resolved').find(
        (message) => message.permissionOccurrenceId === permissionOccurrenceId,
      );
      const bash = messagesOfType(transcript.messages, 'bash-tool-use').filter(
        (message) => message.command === command,
      );
      expect(resolution?.allowed).toBe(true);
      expect(messagesOfType(transcript.messages, 'permission-request')).toHaveLength(1);
      expect(bash.map((message) => message.toolId)).toEqual(alwaysAllow
        ? ['toolu_allowed_bash', 'toolu_allowed_bash_again']
        : ['toolu_allowed_bash']);
      const results = messagesOfType(transcript.messages, 'tool-result');
      for (const { toolId } of bash) {
        const result = results.find((message) => message.toolId === toolId);
        expect(result?.isError).toBe(false);
        expect(JSON.stringify(result?.content)).toContain(output);
      }
      expect(await Bun.file(join(fixture.executionDirs.project, outputName)).text()).toBe(output);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);

  test('records a denied Bash result without executing the command', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('DENIED_BASH_PROMPT');
    const reply = marker('DENIED_BASH_REPLY');
    const outputName = '.claude-scripted-denied-bash';
    const command = `touch ${outputName}`;
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_denied_bash', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withCliFixture('claude-scripted-denied-bash', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'bash-tool-use'
          && row.message.requestedTool.command === command,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted Bash permission request was not found.');
      }
      const permissionOccurrenceId = permission.message.permissionOccurrenceId;

      expect((await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
      })).status).toBe('accepted');
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const transcript = await fixture.client.getMessages(chatId);
      const resolution = messagesOfType(transcript.messages, 'permission-resolved').find(
        (message) => message.permissionOccurrenceId === permissionOccurrenceId,
      );
      const bash = messagesOfType(transcript.messages, 'bash-tool-use').find(
        (message) => message.command === command,
      );
      const result = messagesOfType(transcript.messages, 'tool-result').find(
        (message) => message.toolId === bash?.toolId,
      );
      expect(resolution?.allowed).toBe(false);
      expect(result?.isError).toBe(true);
      expect(await Bun.file(join(fixture.executionDirs.project, outputName)).exists()).toBe(false);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);

  test('renders and decides one exact permission occurrence safely through the CLI', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('CLI_PERMISSION_PROMPT');
    const reply = marker('CLI_PERMISSION_REPLY');
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_cli_permission', 'Bash', { command: REMOVAL_COMMAND }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withCliFixture('claude-scripted-cli-permission', async (fixture) => {
      const target = await createRemovalTarget(fixture);
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'bash-tool-use'
          && row.message.requestedTool.command === REMOVAL_COMMAND,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted removal permission request was not found.');
      }
      const reason = permission.message.reason;
      expect(reason).toContain('Dangerous rmdir operation');
      expect(reason).toContain('$GARCON_SCRIPTED_ROOT');
      const snapshot = await fixture.client.getChatSnapshot(chatId, 0);
      const serverInstanceId = snapshot.transientFeed.serverInstanceId;

      const status = await runCli(fixture, ['status', chatId, '--messages', '0']);
      expect(status).toMatchObject({ exitCode: 0, stderr: '' });
      expect(status.stdout).toContain('pending permissions: 1');
      expect(status.stdout).toContain(`permission reason: ${reason}`);
      expect(status.stdout).toContain(`permission occurrence: ${permission.permissionOccurrenceId}`);
      expect(status.stdout).toContain(`permission run: ${permission.runId}`);
      expect(status.stdout).toContain(`permission server instance: ${serverInstanceId}`);
      expect(status.stdout).toContain(`deny command: garcon-cli`);

      const stale = await runCli(fixture, [
        'permission-decision', chatId, permission.permissionOccurrenceId, 'deny',
        '--run', crypto.randomUUID(),
        '--server-instance', serverInstanceId,
        '--json',
      ]);
      expect(stale.exitCode).toBe(3);
      expect(stale.stdout).toBe('');
      expect(stale.stderr).toContain('PERMISSION_NOT_ACTIONABLE');

      const decisionArgs = [
        'permission-decision', chatId, permission.permissionOccurrenceId, 'deny',
        '--run', permission.runId,
        '--server-instance', serverInstanceId,
        '--json',
      ];
      const accepted = await runCli(fixture, decisionArgs);
      expect(accepted).toMatchObject({ exitCode: 0, stderr: '' });
      expect(JSON.parse(accepted.stdout)).toMatchObject({
        commandType: 'permission-decision',
        chatId,
        status: 'accepted',
      });
      const duplicate = await runCli(fixture, decisionArgs);
      expect(duplicate).toMatchObject({ exitCode: 0, stderr: '' });
      expect(JSON.parse(duplicate.stdout)).toMatchObject({ status: 'duplicate' });

      const conflicting = await runCli(fixture, [
        ...decisionArgs.slice(0, 3),
        'allow',
        ...decisionArgs.slice(4),
      ]);
      expect(conflicting.exitCode).toBe(3);
      expect(conflicting.stdout).toBe('');
      expect(conflicting.stderr).toContain('IDEMPOTENCY_CONFLICT');

      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request').map((request) => request.reason))
        .toEqual([reason]);
      expect(existsSync(target)).toBe(true);
      testEnvironment.model.assertSettled();
    }, {
      namedWorkspace: CLI_PERMISSION_WORKSPACE,
      serverEnvironment: testEnvironment.serverEnvironment,
      executorEnvironment: REMOVAL_ENVIRONMENT,
    });
  }, 60_000);

  test.each(['bypassPermissions', 'manualBypass'] as const)('%s approves removals and keeps questions interactive after restart', async (permissionMode) => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const firstReply = marker('BYPASS_REMOVAL_FIRST_REPLY');
    const output = marker('BYPASS_REMOVAL_OUTPUT');
    const reply = marker('BYPASS_REMOVAL_REPLY');
    const outputName = '.claude-scripted-bypass-ordinary';
    const ordinary = `printf %s ${output} > ${outputName}`;
    testEnvironment.model.scriptTurn([claudeText(firstReply)]);
    testEnvironment.model.scriptTurn([claudeToolUse('toolu_bypass_ordinary', 'Bash', { command: ordinary })]);
    testEnvironment.model.scriptTurn([claudeToolUse('toolu_bypass_removal', 'Bash', { command: REMOVAL_COMMAND })]);
    scriptDatabaseQuestion(testEnvironment.model, reply);

    await withCliFixture('claude-scripted-bypass-removal', async (fixture) => {
      const target = await createRemovalTarget(fixture);
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: marker('BYPASS_REMOVAL_FIRST_PROMPT'),
        permissionMode,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: first.turnId,
        marker: firstReply,
        afterIndex: firstCursor,
      });

      const persisted = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId,
        agentId: 'claude',
      });
      expect(persisted.permissionMode).toBe(permissionMode);
      if (fixture.client.executorId === 'local') {
        await fixture.restartGarcon();
      } else {
        const workerPids = [...fixture.executionProcessIds];
        await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
        expect([...fixture.executionProcessIds]).toEqual(workerPids);
      }
      expect((await fixture.client.getChatSnapshot(chatId, 0)).chat.permissionMode)
        .toBe(permissionMode);

      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.runChat(liveClaudeRunRequest({
        chatId,
        command: marker('BYPASS_REMOVAL_PROMPT'),
        permissionMode,
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted AskUserQuestion permission request was not found.');
      }
      expect(permission.message.requestedTool.type).toBe('ask-user-question-tool-use');
      expect(existsSync(target)).toBe(false);
      expect((await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: [{ questionId: 'Which database?', selectedOptionIds: ['Postgres'] }],
        },
      })).status).toBe('accepted');
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });

      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request').map((request) => request.requestedTool.type))
        .toEqual(['ask-user-question-tool-use']);
      expect(await Bun.file(join(fixture.executionDirs.project, outputName)).text()).toBe(output);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      executorEnvironment: REMOVAL_ENVIRONMENT,
    });
  }, 90_000);

  test('[TLV5-PERM.07-CLAUDE-SCRIPTED-01] keeps permission history inert after a server restart', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = marker('STALE_PERMISSION_PROMPT');
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_stale_permission', 'AskUserQuestion', {
        questions: [{
          question: 'Keep this permission active?',
          header: 'Permission',
          multiSelect: false,
          options: [
            { label: 'Yes', description: '' },
            { label: 'No', description: '' },
          ],
        }],
      }),
    ]);

    await withCliFixture('claude-stale-permission-restart', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        () => true,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') {
        throw new Error('Scripted stale permission request was not found.');
      }
      expect(permission.permissionOccurrenceId).toMatch(PERMISSION_OCCURRENCE_UUID);
      const beforeRestart = await fixture.client.getChatSnapshot(chatId, 0);
      const staleControl = {
        serverInstanceId: beforeRestart.transientFeed.serverInstanceId,
        chatId,
        runId: permission.runId,
        permissionOccurrenceId: permission.permissionOccurrenceId,
      };

      await fixture.restartGarcon();

      const restarted = await fixture.client.getChatSnapshot(chatId, 0);
      expect(restarted.transientFeed.serverInstanceId).not.toBe(staleControl.serverInstanceId);
      expect(restarted.transientFeed.rows).toEqual([]);
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'permission-request')).toEqual([
        expect.objectContaining({
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
        }),
      ]);

      expect(await rejectionOf(fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        control: staleControl,
      }))).toMatchObject({
        status: 409,
        body: {
          errorCode: 'PERMISSION_NOT_ACTIONABLE',
          retryable: false,
        },
      });
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLAUDE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
