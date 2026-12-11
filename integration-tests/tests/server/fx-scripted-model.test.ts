import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { once } from 'node:events';
import { readFile, unlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentAuthStatus } from '../../../contract/agent-execution.js';
import { assistantContents, countUserContent, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { fxProbeFixtureOptions, readFxPromptTerminals } from '../../support/fx-acp-probe.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationDirectories, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import {
  FX_BINARY,
  FX_TEST_MODEL,
  fxNativeSession,
  fxSettingsPath,
  scriptedFxRunRequest,
  scriptedFxStartRequest,
  startScriptedFxTestEnvironment,
  type ScriptedFxTestEnvironment,
} from '../../support/scripted-fx.js';

const TURN_TIMEOUT_MS = 120_000;

let environment: ScriptedFxTestEnvironment | undefined;

function requireEnvironment(): ScriptedFxTestEnvironment {
  if (!environment) throw new Error('Scripted fx environment was not started.');
  return environment;
}

function marker(name: string): string {
  return `SCRIPTED_FX_${name}_${crypto.randomUUID().replaceAll('-', '')}`;
}

function shellCommand(command: string) {
  return { action: 'run', command, profile: 'clean' };
}

function fxAuthUrl(executorId: string): string {
  return `/api/v1/agents/auth?${new URLSearchParams({ agent: 'fx', executorId })}`;
}

async function writeLaunchRecorder(home: string): Promise<void> {
  await writeFile(join(home, 'record-fx'), [
    '#!/bin/sh',
    'if [ "$1" = acp ]; then echo "$$" >> "$HOME/fx-acp-launches"; fi',
    'exec "$SCRIPTED_FX" "$@"',
    '',
  ].join('\n'), { mode: 0o700 });
}

function launchRecorderOptions(current: ScriptedFxTestEnvironment) {
  return {
    serverEnvironment: { ...current.fixtureOptions.serverEnvironment, SCRIPTED_FX: FX_BINARY },
    resolveServerEnvironment: (dirs: IntegrationDirectories) => ({
      ...current.fixtureOptions.resolveServerEnvironment?.(dirs),
      GARCON_FX_BINARY: join(dirs.home, 'record-fx'),
    }),
    async prepareWorkspace(dirs: IntegrationDirectories) {
      await current.fixtureOptions.prepareWorkspace?.(dirs);
      await writeLaunchRecorder(dirs.home);
    },
  };
}

async function readLaunchedProcesses(fixture: IntegrationFixture): Promise<number[]> {
  const launches = (await readFile(join(fixture.executionDirs.home, 'fx-acp-launches'), 'utf8')).trim();
  return launches.split('\n').map(Number);
}

async function waitForLaunchedProcesses(fixture: IntegrationFixture, count: number): Promise<number[]> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  for (;;) {
    const processes = await readLaunchedProcesses(fixture).catch(() => []);
    if (processes.length >= count) return processes;
    if (Date.now() >= deadline) throw new Error(`fx launched ${processes.length} ACP process(es); expected ${count}.`);
    await Bun.sleep(20);
  }
}

test('offers no selectable models and no sign-in when the executor lacks fx', async () => {
  await withIntegrationFixture('fx-missing-cli', async ({ client }) => {
    const catalog = await client.listAgentCatalog();
    expect(catalog.agents.find((agent) => agent.id === 'fx')?.models).toEqual([]);
    expect(await client.get<Record<string, AgentAuthStatus>>(fxAuthUrl(client.executorId)))
      .toMatchObject({ fx: { authenticated: false } });
  }, { resolveServerEnvironment: (dirs) => ({ GARCON_FX_BINARY: join(dirs.home, 'missing-fx') }) });
}, TURN_TIMEOUT_MS);

test('does not treat a different program named fx as the coding agent', async () => {
  await withIntegrationFixture('fx-foreign-cli', async ({ client }) => {
    const catalog = await client.listAgentCatalog();
    expect(catalog.agents.find((agent) => agent.id === 'fx')?.models.map((model) => model.value))
      .not.toContain(FX_TEST_MODEL);
    expect(await client.get<Record<string, AgentAuthStatus>>(fxAuthUrl(client.executorId)))
      .toMatchObject({ fx: { authenticated: false } });
  }, {
    resolveServerEnvironment: (dirs) => ({ GARCON_FX_BINARY: join(dirs.home, 'foreign-fx') }),
    async prepareWorkspace(dirs) {
      await writeFile(join(dirs.home, 'foreign-fx'), '#!/bin/sh\necho 20.0.2\n', { mode: 0o700 });
    },
  });
}, TURN_TIMEOUT_MS);

describe.skipIf(!FX_BINARY)('scripted fx', () => {
  beforeEach(() => {
    environment = startScriptedFxTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('reports signed-out authentication without treating catalog contents as evidence of sign-in', async () => {
    await withIntegrationFixture('fx-signed-out', async ({ client }) => {
      const fx = (await client.listAgentCatalog()).agents.find((agent) => agent.id === 'fx');
      expect(fx).toBeDefined();
      expect(fx?.models.some((model) => model.value === FX_TEST_MODEL)).toBe(false);
      expect(await client.get<Record<string, AgentAuthStatus>>(fxAuthUrl(client.executorId)))
        .toMatchObject({ fx: { authenticated: false, source: 'none' } });
    }, {
      serverEnvironment: {
        GARCON_FX_BINARY: FX_BINARY,
        FX_AUTO_UPGRADE: '0',
        FX_SOUND: '0',
        FX_GATEWAY_BASE_URL: 'http://127.0.0.1:9/unexpected-gateway',
      },
      resolveServerEnvironment: (dirs) => ({ FX_HOME: join(dirs.home, '.fx') }),
      prepareRemoteController: async (dirs) => ({ FX_HOME: join(dirs.home, '.fx') }),
    });
  }, TURN_TIMEOUT_MS);

  test('lists the configured connection models and reports sign-in on the selected executor only', async () => {
    const testEnvironment = requireEnvironment();
    await withIntegrationFixture('fx-scripted-catalog', async (fixture) => {
      const fx = (await fixture.client.listAgentCatalog()).agents.find((agent) => agent.id === 'fx');
      if (!fx) throw new Error('fx was not listed in the catalog.');
      expect(fx.label).toBe('Vercel fx');
      expect(fx.defaultModel).toBe('default');
      expect(fx.models.map((model) => model.value)).toEqual(['default', FX_TEST_MODEL]);
      expect(fx.supportsSteering).toBe(true);
      expect(fx.supportsFork).toBe(true);
      expect(fx.supportsForkAtMessage).toBe(true);
      expect(fx.supportsForkWhileRunning).toBe(true);
      expect(fx.supportsImages).toBe(false);
      expect(fx.supportedPermissionModes).toEqual(['default']);
      expect(await fixture.client.get<Record<string, AgentAuthStatus>>(fxAuthUrl(fixture.client.executorId)))
        .toMatchObject({ fx: { authenticated: true } });
      if (fixture.client.executorId !== 'local') {
        expect(await fixture.client.get<Record<string, AgentAuthStatus>>(fxAuthUrl('local')))
          .toMatchObject({ fx: { authenticated: false } });
      }
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('answers a prompt through the configured connection and keeps the native session on the selected executor', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('FIRST_PROMPT');
    const reply = marker('FIRST_REPLY');
    testEnvironment.model.scriptTurn((request) => {
      expect(request.body.model).toBe(FX_TEST_MODEL);
      expect(request.userTexts).toEqual([prompt]);
      return [chatCompletionsText(reply)];
    });

    await withIntegrationFixture('fx-scripted-prompt', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: prompt,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(messages)).toEqual([prompt]);
      expect(assistantContents(messages)).toEqual([reply]);
      const session = await fxNativeSession(fixture, chatId);
      expect(session.logPath).toBe(join(
        fixture.executionDirs.home, '.fx', 'sessions', 'v2', session.agentSessionId, 'log.jsonl',
      ));
      if (fixture.executionDirs.home !== fixture.dirs.home) {
        expect(await Bun.file(join(
          fixture.dirs.home, '.fx', 'sessions', 'v2', session.agentSessionId, 'log.jsonl',
        )).exists()).toBe(false);
      }
      expect(testEnvironment.model.requests()).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('asks before a shell command and runs it once when allowed', async () => {
    const testEnvironment = requireEnvironment();
    const output = marker('COMMAND_OUTPUT');
    const reply = marker('COMMAND_REPLY');
    const command = `printf %s ${output} > command-output.txt && cat command-output.txt`;
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-shell-once', 'shell', shellCommand(command))]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-command-allow-once', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'run the scripted command',
      }));
      const permission = await fixture.client.waitForTransientPermission(chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'bash-tool-use'
          && row.message.requestedTool.command === command,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      if (permission.message.type !== 'permission-request') throw new Error('Expected a command permission request.');
      const markerFile = Bun.file(join(fixture.executionDirs.project, 'command-output.txt'));
      expect(await markerFile.exists()).toBe(false);

      expect((await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      })).status).toBe('accepted');
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      expect(await readFile(join(fixture.executionDirs.project, 'command-output.txt'), 'utf8')).toBe(output);
      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(messagesOfType(messages, 'bash-tool-use')).toEqual([
        expect.objectContaining({ toolId: 'fx-shell-once', command }),
      ]);
      expect(messagesOfType(messages, 'tool-result').filter((message) => message.toolId === 'fx-shell-once'))
        .toEqual([expect.objectContaining({ isError: false })]);
      expect(messagesOfType(messages, 'permission-resolved')).toEqual([expect.objectContaining({ allowed: true })]);
      expect(messagesOfType(messages, 'unknown-tool-use')).toEqual([]);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('denies a command without running it and lets the turn finish', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('DENY_REPLY');
    const command = 'printf %s denied > denied-command.txt && cat denied-command.txt';
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-shell-denied', 'shell', shellCommand(command))]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-command-deny', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'try the denied command',
      }));
      const permission = await fixture.client.waitForTransientPermission(chatId,
        (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      if (permission.message.type !== 'permission-request') throw new Error('Expected a command permission request.');
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      expect(await Bun.file(join(fixture.executionDirs.project, 'denied-command.txt')).exists()).toBe(false);
      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(assistantContents(messages)).toEqual([reply]);
      expect(messagesOfType(messages, 'tool-result')).toEqual([
        expect.objectContaining({ toolId: 'fx-shell-denied', isError: true }),
      ]);
      expect(messagesOfType(messages, 'permission-resolved')).toEqual([expect.objectContaining({ allowed: false })]);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('scopes an allowed-for-this-session grant to the live session without editing the profile', async () => {
    const testEnvironment = requireEnvironment();
    const command = 'printf %s granted > granted.txt && cat granted.txt';
    const replies = ['FIRST_TURN_REPLY', 'SECOND_TURN_REPLY', 'OTHER_SESSION_REPLY'].map(marker);
    for (const [index, toolId] of ['fx-shell-first', 'fx-shell-second', 'fx-shell-other'].entries()) {
      testEnvironment.model.scriptTurn([chatCompletionsToolUse(toolId, 'shell', shellCommand(command))]);
      testEnvironment.model.scriptTurn([chatCompletionsText(replies[index]!)]);
    }

    await withIntegrationFixture('fx-scripted-command-allow-session', async (fixture) => {
      const settings = await readFile(fxSettingsPath(fixture.executionDirs), 'utf8');
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'run the granted command',
      }));
      const permission = await fixture.client.waitForTransientPermission(chatId,
        (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
        { afterIndex: firstCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      if (permission.message.type !== 'permission-request') throw new Error('Expected a command permission request.');
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: true,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: replies[0]!, afterIndex: firstCursor });

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: 'run it again' }));
      await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: replies[1]!, afterIndex: secondCursor });
      expect(fixture.client.eventsSince(secondCursor).some((event) => event.type === 'chat-transient-feed-mutation'
        && event.chatId === chatId
        && event.mutation.kind === 'upsert'
        && event.mutation.row.message.type === 'permission-request')).toBe(false);

      const otherChatId = fixture.newChatId();
      const otherCursor = fixture.client.markEvents();
      const other = await fixture.client.startChat(scriptedFxStartRequest({
        chatId: otherChatId, projectPath: fixture.executionDirs.project, command: 'run the granted command elsewhere',
      }));
      const otherPermission = await fixture.client.waitForTransientPermission(otherChatId,
        (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
        { afterIndex: otherCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      if (otherPermission.message.type !== 'permission-request') throw new Error('Expected a fresh permission request.');
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId: otherChatId,
        permissionOccurrenceId: otherPermission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      await waitForVisibleResponse({
        fixture, chatId: otherChatId, turnId: other.turnId, marker: replies[2]!, afterIndex: otherCursor,
      });

      expect(await readFile(join(fixture.executionDirs.project, 'granted.txt'), 'utf8')).toBe('granted');
      expect(await readFile(fxSettingsPath(fixture.executionDirs), 'utf8')).toBe(settings);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('reports a nonzero command as a tool error, not a failed turn', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('NONZERO_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-shell-nonzero', 'shell', shellCommand('printf %s out; exit 9'))]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-nonzero-command', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'run the failing command',
      }));
      const permission = await fixture.client.waitForTransientPermission(chatId,
        (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      if (permission.message.type !== 'permission-request') throw new Error('Expected a command permission request.');
      await fixture.client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(assistantContents(messages)).toEqual([reply]);
      expect(messagesOfType(messages, 'error')).toEqual([]);
      expect(messagesOfType(messages, 'tool-result')).toEqual([
        expect.objectContaining({ toolId: 'fx-shell-nonzero', isError: true }),
      ]);
      expect(testEnvironment.model.requests().at(-1)?.toolResults).toEqual([
        expect.objectContaining({ toolCallId: 'fx-shell-nonzero', content: expect.stringContaining('"exit_code":9') }),
      ]);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('asks before each file change and records one write and one edit', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('EDITS_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-write', 'write_file', { path: 'created.txt', content: 'created\n' })]);
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-edit', 'edit_file', {
      path: 'created.txt', old_string: 'created', new_string: 'edited',
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-edits', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'create and edit a file',
      }));
      for (const expectedType of ['write-tool-use', 'edit-tool-use']) {
        const permission = await fixture.client.waitForTransientPermission(chatId,
          (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === expectedType,
          { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
        if (permission.message.type !== 'permission-request') throw new Error(`Expected a ${expectedType} permission request.`);
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(),
          chatId,
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allow: true,
          alwaysAllow: false,
        });
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      expect(await readFile(join(fixture.executionDirs.project, 'created.txt'), 'utf8')).toBe('edited\n');
      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(messagesOfType(messages, 'write-tool-use').map((message) => message.toolId)).toEqual(['fx-write']);
      expect(messagesOfType(messages, 'edit-tool-use').map((message) => message.toolId)).toEqual(['fx-edit']);
      expect(messagesOfType(messages, 'tool-result').filter((message) => message.isError)).toEqual([]);
      expect(messagesOfType(messages, 'unknown-tool-use')).toEqual([]);
      testEnvironment.model.assertSettled();
    }, testEnvironment.fixtureOptions);
  }, TURN_TIMEOUT_MS);

  test('launches ask over a saved auto preference without editing the profile', async () => {
    const askEnvironment = startScriptedFxTestEnvironment({ permissionMode: 'auto' });
    const command = 'printf %s asked > asked.txt && cat asked.txt';
    const replies = ['ASK_REPLY', 'EXPLICIT_MODEL_REPLY', 'AFTER_RESTART_REPLY'].map(marker);
    try {
      askEnvironment.model.scriptTurn([chatCompletionsToolUse('fx-shell-ask', 'shell', shellCommand(command))]);
      for (const reply of replies) askEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

      await withIntegrationFixture('fx-scripted-ask-over-auto', async (fixture) => {
        const settings = fxSettingsPath(fixture.executionDirs);
        const original = await readFile(settings, 'utf8');
        expect(JSON.parse(original).permission_mode).toBe('auto');
        const chatId = fixture.newChatId();
        const firstCursor = fixture.client.markEvents();
        const first = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'run the command',
        }));
        const permission = await fixture.client.waitForTransientPermission(chatId,
          (row) => row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use',
          { afterIndex: firstCursor, timeoutMs: 30_000 });
        if (permission.message.type !== 'permission-request') throw new Error('Expected ask behavior over the saved auto preference.');
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(),
          chatId,
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allow: true,
          alwaysAllow: false,
        });
        await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: replies[0]!, afterIndex: firstCursor });

        const secondCursor = fixture.client.markEvents();
        const second = await fixture.client.runChat(scriptedFxRunRequest({
          chatId, command: 'continue with an explicit model', model: FX_TEST_MODEL,
        }));
        await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: replies[1]!, afterIndex: secondCursor });
        const session = await fxNativeSession(fixture, chatId);
        expect(await readFile(settings, 'utf8')).toBe(original);

        await fixture.restartGarcon();
        expect(await readFile(settings, 'utf8')).toBe(original);
        const thirdCursor = fixture.client.markEvents();
        const third = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: 'continue after restart' }));
        await waitForVisibleResponse({ fixture, chatId, turnId: third.turnId, marker: replies[2]!, afterIndex: thirdCursor });

        expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
        expect(await readFile(join(fixture.executionDirs.project, 'asked.txt'), 'utf8')).toBe('asked');
        expect(await readFile(settings, 'utf8')).toBe(original);
        expect(askEnvironment.model.requests().at(-1)?.userTexts).toEqual([
          'run the command', 'continue with an explicit model', 'continue after restart',
        ]);
        askEnvironment.model.assertSettled();
      }, { ...askEnvironment.fixtureOptions, executorReadiness: 'primary-and-bulk' });
    } finally {
      askEnvironment.dispose();
    }
  }, TURN_TIMEOUT_MS);

  test('stops a running turn on one child and continues the same session', async () => {
    const testEnvironment = requireEnvironment();
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText('never delivered')]);
    const reply = marker('AFTER_STOP');
    const successor = testEnvironment.model.scriptHeldTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-stop', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'start a long turn',
      }));
      const stoppedRequest = await withTimeoutOf(held.requested, LIVE_TURN_TIMEOUT_MS, 'fx did not dispatch the interruptible turn');
      expect(stoppedRequest.abortedAt).toBeNull();
      const launches = join(fixture.executionDirs.home, 'fx-acp-launches');
      const firstLaunch = await readFile(launches, 'utf8');
      expect(firstLaunch).toMatch(/^\d+\n$/);
      const session = await fxNativeSession(fixture, chatId);

      const stopCursor = fixture.client.markEvents();
      expect((await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome)
        .toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });

      const nextCursor = fixture.client.markEvents();
      const next = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: 'continue after stop' }));
      await withTimeoutOf(successor.requested, LIVE_TURN_TIMEOUT_MS, 'fx did not dispatch the successor turn');
      const abortDeadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
      while (stoppedRequest.abortedAt === null && Date.now() < abortDeadline) await Bun.sleep(20);
      expect(stoppedRequest.abortedAt).not.toBeNull();
      expect(await readFile(launches, 'utf8')).toBe(firstLaunch);
      held.release();
      successor.release();
      await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: reply, afterIndex: nextCursor });

      expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(assistantContents(messages)).toEqual([reply]);
      expect(fixture.client.eventsSince(cursor).some((event) => event.type === 'chat-messages'
        && event.messages.some((entry) => entry.message.type === 'assistant-message'
          && entry.message.content.includes('never delivered')))).toBe(false);
      testEnvironment.model.assertSettled();
    }, launchRecorderOptions(testEnvironment));
  }, TURN_TIMEOUT_MS);

  test('fails only the rejected model turn and continues the same native session', async () => {
    const testEnvironment = requireEnvironment();
    testEnvironment.model.scriptFault({
      kind: 'http-error', status: 400, message: 'Scripted request rejected.', code: 'invalid_request_error',
    });
    const reply = marker('AFTER_REJECTION');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('fx-scripted-model-rejection', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'trigger the model error',
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      const nativeTerminals = await readFxPromptTerminals(fixture.executionDirs.home);
      expect(nativeTerminals).toEqual([
        expect.objectContaining({ stopReason: 'refusal', error: null }),
      ]);
      expect(terminal.type, JSON.stringify(nativeTerminals)).toBe('agent-run-failed');

      const failed = (await fixture.client.getMessages(chatId)).messages;
      expect(messagesOfType(failed, 'error').map((message) => message.content))
        .toEqual(['Vercel fx refused the prompt.']);
      const partial = assistantContents(failed);
      expect(partial).toEqual([expect.stringContaining('Scripted request rejected.')]);
      const session = await fxNativeSession(fixture, chatId);
      const nextCursor = fixture.client.markEvents();
      const next = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: 'try again' }));
      await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: reply, afterIndex: nextCursor });

      expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
      const recovered = (await fixture.client.getMessages(chatId)).messages;
      expect(assistantContents(recovered)).toEqual([...partial, reply]);
      expect(fixture.client.eventsSince(cursor).filter((event) =>
        (event.type === 'agent-run-failed' || event.type === 'agent-run-finished')
        && event.chatId === chatId && event.turnId === turn.turnId)).toEqual([terminal]);
      expect(countUserContent(recovered, 'trigger the model error')).toBe(1);
      expect(testEnvironment.model.requests().at(-1)?.userTexts).not.toContain('trigger the model error');
      testEnvironment.model.assertSettled();
    }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY));
  }, TURN_TIMEOUT_MS);

  test('resumes the native session after a server restart without replaying the first turn', async () => {
    const testEnvironment = requireEnvironment();
    const firstPrompt = marker('RESTART_FIRST_PROMPT');
    const firstReply = marker('RESTART_FIRST_REPLY');
    const secondPrompt = marker('RESTART_SECOND_PROMPT');
    const secondReply = marker('RESTART_SECOND_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn((request) => {
      expect(request.userTexts).toEqual([firstPrompt, secondPrompt]);
      return [chatCompletionsText(secondReply)];
    });

    await withIntegrationFixture('fx-scripted-restart', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: firstPrompt,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: firstReply, afterIndex: firstCursor });
      const session = await fxNativeSession(fixture, chatId);

      await fixture.restartGarcon();

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: secondPrompt }));
      await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: secondReply, afterIndex: secondCursor });
      expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
      const transcript = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(transcript)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(transcript)).toEqual([firstReply, secondReply]);
      expect(testEnvironment.model.requests()).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, { ...testEnvironment.fixtureOptions, executorReadiness: 'primary-and-bulk' });
  }, TURN_TIMEOUT_MS);

  test('retires only the lost child and resumes the same session', async () => {
    const testEnvironment = requireEnvironment();
    const replies = ['BEFORE_DEATH_REPLY', 'AFTER_IDLE_DEATH_REPLY', 'AFTER_BUSY_DEATH_REPLY'].map(marker);
    const promptOf = ['before the child dies', 'after the idle child dies', 'after the busy child dies'];
    testEnvironment.model.scriptTurn([chatCompletionsText(replies[0]!)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(replies[1]!)]);
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText('lost with the child')]);
    testEnvironment.model.scriptTurn([chatCompletionsText(replies[2]!)]);

    await withIntegrationFixture('fx-scripted-child-death', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedFxStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: promptOf[0]!,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: replies[0]!, afterIndex: firstCursor });
      const session = await fxNativeSession(fixture, chatId);
      const [idleChild] = await waitForLaunchedProcesses(fixture, 1);
      process.kill(idleChild!, 'SIGKILL');

      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: promptOf[1]! }));
      await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: replies[1]!, afterIndex: secondCursor });
      expect(await waitForLaunchedProcesses(fixture, 2)).toHaveLength(2);

      const thirdCursor = fixture.client.markEvents();
      const third = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: promptOf[2]! }));
      const lostRequest = await withTimeoutOf(held.requested, LIVE_TURN_TIMEOUT_MS, 'fx did not dispatch the held turn');
      const [, busyChild] = await waitForLaunchedProcesses(fixture, 2);
      process.kill(busyChild!, 'SIGKILL');
      expect((await fixture.client.waitForTurnTerminal(chatId, third.turnId, {
        afterIndex: thirdCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-failed');
      held.release();

      const fourthCursor = fixture.client.markEvents();
      const fourth = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: promptOf[2]! }));
      await waitForVisibleResponse({ fixture, chatId, turnId: fourth.turnId, marker: replies[2]!, afterIndex: fourthCursor });

      expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
      const messages = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(messages)).toEqual(promptOf.slice(0, 2).concat(promptOf[2]!, promptOf[2]!));
      expect(assistantContents(messages)).toEqual(replies);
      expect(fixture.client.eventsSince(cursorOf(thirdCursor)).some((event) => event.type === 'chat-messages'
        && event.messages.some((entry) => entry.message.type === 'assistant-message'
          && entry.message.content.includes('lost with the child')))).toBe(false);
      expect(lostRequest.abortedAt).not.toBeNull();
      testEnvironment.model.assertSettled();
    }, launchRecorderOptions(testEnvironment));
  }, TURN_TIMEOUT_MS);
});

function withTimeoutOf<T>(promise: Promise<T>, timeoutMs: number, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), timeoutMs);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

function cursorOf(cursor: number): number {
  return cursor;
}
