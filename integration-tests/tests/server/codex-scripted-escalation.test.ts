import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import { appendFile, mkdtemp, readFile, rm } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { shellQuote } from '../../support/shell-quote.js';
import type { ChatProcessingUpdatedMessage, ChatSessionCreatedMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  countUserContent,
  messagesOfType,
} from '../../support/chat-assertions.js';
import {
  codexAssistantMessage,
  codexExecCommandCall,
  codexWriteStdinCall,
} from '../../support/fake-codex-model.js';
import { forkAfterSourceSettles } from '../../support/fork-test-support.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

describe('scripted Codex escalation', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterEach(() => {
    environment?.model.reset();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test.each([
    ['Default override of Manual Bypass', 'manualBypass', ['default', undefined]],
    ['Manual Bypass override of Default', 'default', ['manualBypass', undefined]],
    ['one Default override', 'bypassPermissions', ['default']],
    ['ordinary turn after Bypass', 'default', ['bypassPermissions', undefined]],
    ['composer round trip', 'default', ['bypassPermissions', 'default']],
    ['configured workspace round trip', 'default', ['default', 'bypassPermissions', 'default']],
  ] as const)('%s respects the turn sandbox', async (label, saved, overrides) => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const probe = createLiveCodexProtocolProbe(serverEnvironment);
    const manual = saved === 'manualBypass' || overrides.some(mode => mode === 'manualBypass');
    const composer = label === 'composer round trip';
    const changeEffort = label === 'configured workspace round trip';
    const configured = composer || changeEffort;
    const root = await mkdtemp(join(homedir(), '.codex-mode-'));
    const extra = await mkdtemp(join(root, 'extra-'));
    try {
      await withIntegrationFixture('codex-scripted-mode', async (fixture) => {
        const chatId = fixture.newChatId();
        let previousClients = new Map<string, number>();
        for (const [index, permissionMode] of [saved, ...overrides].entries()) {
          if (composer && index > 0) {
            const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
              method: 'PATCH',
              headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ chatId, permissionMode }),
            });
            expect(await response.json()).toMatchObject({ success: true, permissionMode });
          }
          if (changeEffort && index === 1) {
            const response = await fixture.client.fetch('/api/v1/chats/execution-settings', {
              method: 'PATCH',
              headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ chatId, thinkingMode: 'high' }),
            });
            expect(await response.json()).toMatchObject({ success: true, thinkingMode: 'high' });
          }
          const effectiveMode = permissionMode ?? saved;
          const outside = join(root, String(index));
          const allowed = join(extra, String(index));
          const marker = crypto.randomUUID();
          if (configured && permissionMode === 'default') {
            testEnvironment.model.scriptTurn([codexExecCommandCall(
              `call_config_${index}`,
              'printf %s "${CODEX_SANDBOX_NETWORK_DISABLED:-enabled}" > ' + shellQuote(allowed),
            )]);
          }
          testEnvironment.model.scriptTurn([codexExecCommandCall(
            `call_mode_${index}`, 'printf written > ' + shellQuote(outside),
            manual ? {
              sandbox_permissions: 'require_escalated',
              justification: 'Write outside the project',
            } : {},
          )]);
          testEnvironment.model.scriptTurn([codexAssistantMessage(marker)]);
          const afterIndex = fixture.client.markEvents();
          const input = { chatId, command: `Run command ${index}` };
          const turn = index === 0
            ? await fixture.client.startChat(liveCodexStartRequest({
              ...input, projectPath: fixture.dirs.project, permissionMode: saved,
            }))
            : await fixture.client.runChat({
              ...liveCodexRunRequest(input),
              permissionMode: composer ? undefined : permissionMode,
              thinkingMode: changeEffort && index > 0 ? 'high' : 'low',
            });
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker, afterIndex });
          if (effectiveMode !== 'default') {
            expect(await readFile(outside, 'utf8')).toBe('written');
          } else {
            expect(await Bun.file(outside).exists()).toBe(false);
            if (configured) expect(await readFile(allowed, 'utf8')).toBe('enabled');
          }
          const clients = await probe.readTurnClients();
          expect(clients.size).toBe(1);
          if (changeEffort && index === 1) expect(clients).toEqual(previousClients);
          previousClients = clients;
        }
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment,
        prepareWorkspace: async (directories) => {
          await testEnvironment.prepareWorkspace(directories);
          await probe.prepareWorkspace(directories);
          if (configured) {
            await appendFile(join(directories.home, '.codex', 'config.toml'),
              `\n[sandbox_workspace_write]\nnetwork_access = true\nwritable_roots = [${JSON.stringify(extra)}]\n`);
          }
        },
      });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }, 180_000);

  test('forks a Default chat immediately after a one-off Bypass turn', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const outside = join(homedir(), `.codex-fork-${crypto.randomUUID()}`);
    try {
      await withIntegrationFixture('codex-fork-access', async (fixture) => {
        const { client } = fixture;
        const source = fixture.newChatId();
        const child = fixture.newChatId();
        for (const step of ['start', 'override', 'child'] as const) {
          const chatId = step === 'child' ? child : source;
          if (step === 'child') {
            await forkAfterSourceSettles(fixture, source, child);
            expect((await client.getChatSnapshot(child)).chat.permissionMode).toBe('default');
          }
          const file = `${outside}-${step}`;
          if (step !== 'start') {
            testEnvironment.model.scriptTurn([codexExecCommandCall(
              `call_${step}`, 'printf written > ' + shellQuote(file),
            )]);
          }
          const marker = crypto.randomUUID();
          testEnvironment.model.scriptTurn([codexAssistantMessage(marker)]);
          const afterIndex = client.markEvents();
          const turn = step === 'start'
            ? await client.startChat(liveCodexStartRequest({
              chatId, projectPath: fixture.dirs.project, command: step, permissionMode: 'default',
            }))
            : await client.runChat({
              ...liveCodexRunRequest({ chatId, command: step }),
              permissionMode: step === 'override' ? 'bypassPermissions' : undefined,
            });
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker, afterIndex });
          if (step === 'override') expect(await readFile(file, 'utf8')).toBe('written');
          if (step === 'child') expect(await Bun.file(file).exists()).toBe(false);
        }
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment: testEnvironment.serverEnvironment,
        prepareWorkspace: directories => testEnvironment.prepareWorkspace(directories),
      });
    } finally {
      await rm(`${outside}-override`, { force: true });
      await rm(`${outside}-child`, { force: true });
    }
  }, 120_000);

  test('requires stopping a full-access turn before saving Default', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const outside = join(homedir(), `.codex-held-${crypto.randomUUID()}`);
    try {
      await withIntegrationFixture('codex-held-bypass', async (fixture) => {
        const chatId = fixture.newChatId();
        const { client } = fixture;
        const path = '/api/v1/chats/execution-settings';
        const patch = { chatId, permissionMode: 'default' };
        const held = testEnvironment.model.scriptHeldTurn([codexAssistantMessage('Finished')]);
        const turn = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.dirs.project, command: 'Wait', permissionMode: 'bypassPermissions',
        }));
        try {
          await held.requested;
          const response = await client.fetch(path, {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify(patch),
          });
          expect(await response.json()).toMatchObject({
            success: false, errorCode: 'INVALID_SETTINGS', error: expect.stringContaining('Stop the turn'),
          });
          expect((await client.getChatSnapshot(chatId)).chat.permissionMode).toBe('bypassPermissions');
        } finally {
          held.release();
        }
        await client.waitForTurnTerminal(chatId, turn.turnId);
        await client.waitForProcessing(chatId, false);
        expect(await client.patch(path, patch)).toMatchObject({ success: true, ...patch });
        testEnvironment.model.scriptTurn([codexExecCommandCall('call_after', 'printf written > ' + shellQuote(outside))]);
        const marker = crypto.randomUUID();
        testEnvironment.model.scriptTurn([codexAssistantMessage(marker)]);
        const afterIndex = client.markEvents();
        const next = await client.runChat({
          ...liveCodexRunRequest({ chatId, command: 'Try outside write' }), permissionMode: undefined,
        });
        await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker, afterIndex });
        expect(await Bun.file(outside).exists()).toBe(false);
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment: testEnvironment.serverEnvironment,
        prepareWorkspace: directories => testEnvironment.prepareWorkspace(directories),
      });
    } finally {
      await rm(outside, { force: true });
    }
  }, 120_000);

  test('auto-approves one escalate-first command in manual bypass', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocolProbe = createLiveCodexProtocolProbe(serverEnvironment);
    const marker = `SCRIPTED_CODEX_ESCALATE_FIRST_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CODEX_ESCALATE_FIRST_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const outsidePath = join(process.cwd(), `.scripted-codex-${crypto.randomUUID()}`);
    const command = `printf %s ${marker} > ${shellQuote(outsidePath)} && cat ${shellQuote(outsidePath)}`;
    try {
      await withIntegrationFixture('codex-scripted-escalate-first', async (fixture) => {
        const chatId = fixture.newChatId();
        const prompt = `Run the scripted escalate-first command for ${marker}.`;
        const cursor = fixture.client.markEvents();
        const held = testEnvironment.model.scriptHeldTurn([
          codexExecCommandCall('call_escalated', command, {
            sandbox_permissions: 'require_escalated',
            justification: 'test requires writing outside the workspace',
          }),
        ]);
        testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);

        const turn = await fixture.client.startChat(liveCodexStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: prompt,
          permissionMode: 'manualBypass',
        })).then(async (started) => {
          const session = await fixture.client.waitForEvent(
            (event): event is ChatSessionCreatedMessage =>
              event.type === 'chat-session-created' && event.chatId === chatId,
            `${chatId} session created`,
            { afterIndex: cursor },
          );
          const afterSession = cursor + fixture.client.eventsSince(cursor).indexOf(session) + 1;
          await fixture.client.waitForEvent(
            (event): event is ChatProcessingUpdatedMessage => event.type === 'chat-processing-updated'
              && event.chatId === chatId && event.phase === 'running',
            `${chatId} running after launch`,
            { afterIndex: afterSession },
          );
          return started;
        }).finally(held.release);
        await waitForVisibleResponse({
          fixture,
          chatId,
          turnId: turn.turnId,
          marker: reply,
          afterIndex: cursor,
        });

        expect((await readFile(outsidePath, 'utf8')).trim()).toBe(marker);
        expect(await protocolProbe.waitForApprovalRequest()).toBe(
          'item/commandExecution/requestApproval',
        );
        expect(await protocolProbe.readApprovalRequests()).toEqual([
          'item/commandExecution/requestApproval',
        ]);
        const streamed = await fixture.client.getMessages(chatId);
        const executions = expectExecutions(
          streamed,
          command,
          marker,
          ['call_escalated'],
        );
        expect(messagesOfType(streamed.messages, 'permission-request')).toEqual([]);
        await fixture.restartGarcon();
        const restored = await fixture.client.getMessages(chatId);
        expect(expectExecutions(restored, command, marker, ['call_escalated'])).toEqual(executions);
        expect(messagesOfType(restored.messages, 'permission-request')).toEqual([]);
        expect(countUserContent(restored.messages, prompt)).toBe(1);
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment,
        prepareWorkspace: async (directories) => {
          await testEnvironment.prepareWorkspace(directories);
          await protocolProbe.prepareWorkspace(directories);
        },
      });
    } finally {
      await rm(outsidePath, { force: true });
    }
  });

  test('persists exactly the streamed sandbox attempts across restart', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocolProbe = createLiveCodexProtocolProbe(serverEnvironment);
    const marker = `SCRIPTED_CODEX_SANDBOX_RETRY_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CODEX_SANDBOX_RETRY_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const prompt = `Run the scripted sandbox-first command for ${marker}.`;
    const outsidePath = join(homedir(), `.scripted-codex-${crypto.randomUUID()}`);
    const command = `printf %s ${marker} > ${shellQuote(outsidePath)} && cat ${shellQuote(outsidePath)}`;
    testEnvironment.model.scriptTurn([codexExecCommandCall('call_sandboxed', command)]);
    testEnvironment.model.scriptTurn((request) => {
      const failed = request.functionCallOutputs.find(
        (output) => output.callId === 'call_sandboxed',
      );
      if (!failed) throw new Error('Sandboxed attempt output never reached the model.');
      if (/Process exited with code 0(?:\n|$)/.test(failed.output)) {
        throw new Error('Codex sandbox capability probe unexpectedly allowed the outside write.');
      }
      testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);
      return [codexExecCommandCall('call_escalated_retry', command, {
        sandbox_permissions: 'require_escalated',
        justification: 'sandbox denied the write',
      })];
    });

    try {
      await withIntegrationFixture('codex-scripted-sandbox-retry', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(liveCodexStartRequest({
          chatId,
          projectPath: fixture.dirs.project,
          command: prompt,
          permissionMode: 'manualBypass',
        }));
        await waitForVisibleResponse({
          fixture,
          chatId,
          turnId: turn.turnId,
          marker: reply,
          afterIndex: cursor,
        });

        expect((await readFile(outsidePath, 'utf8')).trim()).toBe(marker);
        expect(await protocolProbe.waitForApprovalRequest()).toBe(
          'item/commandExecution/requestApproval',
        );
        expect(await protocolProbe.readApprovalRequests()).toEqual([
          'item/commandExecution/requestApproval',
        ]);

        const streamed = await fixture.client.getMessages(chatId);
        const liveCommandIds = await protocolProbe.readCompletedCommandItemIds();
        expect([
          ['call_escalated_retry'],
          ['call_sandboxed', 'call_escalated_retry'],
        ]).toContainEqual(liveCommandIds);
        const streamedExecutions = expectExecutions(streamed, command, marker, liveCommandIds);
        expect(assistantContents(streamed.messages).some((content) => content.includes(reply)))
          .toBe(true);

        await fixture.restartGarcon();
        const restored = await fixture.client.getMessages(chatId);
        expect(expectExecutions(restored, command, marker, liveCommandIds)).toEqual(streamedExecutions);
        expect(restored).toEqual(streamed);
        expect(countUserContent(restored.messages, prompt)).toBe(1);
        testEnvironment.model.assertSettled();
      }, {
        serverEnvironment,
        prepareWorkspace: async (directories) => {
          await testEnvironment.prepareWorkspace(directories);
          await protocolProbe.prepareWorkspace(directories);
        },
      });
    } finally {
      await rm(outsidePath, { force: true });
    }
  });

  test('keeps repeated write-stdin approvals distinct for one native command', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocolProbe = createLiveCodexProtocolProbe(serverEnvironment);
    const firstMarker = `SCRIPTED_CODEX_STDIN_FIRST_${crypto.randomUUID().replaceAll('-', '')}`;
    const secondMarker = `SCRIPTED_CODEX_STDIN_SECOND_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CODEX_STDIN_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const terminalCommand = '/bin/bash --noprofile --norc';
    let sessionId = 0;
    await withIntegrationFixture('codex-scripted-stdin-approvals', async (fixture) => {
      testEnvironment.model.scriptTurn([
        codexExecCommandCall('open_terminal', terminalCommand, {
          tty: true,
          yield_time_ms: 200,
          sandbox_permissions: 'require_escalated',
          justification: 'test requires an unsandboxed interactive terminal',
        }),
      ]);
      testEnvironment.model.scriptTurn((request) => {
        const opened = request.functionCallOutputs.find(
          (output) => output.callId === 'open_terminal',
        );
        const match = opened?.output.match(/Process running with session ID (\d+)/);
        sessionId = Number(match?.[1]);
        if (!Number.isSafeInteger(sessionId) || sessionId <= 0) {
          throw new Error(`Interactive terminal did not remain open: ${opened?.output}`);
        }
        return [codexAssistantMessage('Terminal opened.')];
      });
      testEnvironment.model.scriptTurn(() => [
        codexWriteStdinCall('stdin_first', sessionId, `printf '%s\\n' ${firstMarker}\n`),
      ]);
      testEnvironment.model.scriptTurn((request) => {
        const first = request.functionCallOutputs.find(
          (output) => output.callId === 'stdin_first',
        );
        if (!first) throw new Error('First stdin output never reached the model.');
        return [codexWriteStdinCall(
          'stdin_second',
          sessionId,
          `printf '%s\\n' ${secondMarker}; exit\n`,
        )];
      });
      testEnvironment.model.scriptTurn((request) => {
        const second = request.functionCallOutputs.find(
          (output) => output.callId === 'stdin_second',
        );
        if (!second?.output.includes(secondMarker)) {
          throw new Error(`Second stdin output did not contain its marker: ${second?.output}`);
        }
        return [codexAssistantMessage(reply)];
      });

      const chatId = fixture.newChatId();
      const openCursor = fixture.client.markEvents();
      const opened = await fixture.client.startChat(liveCodexStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'Open the scripted interactive terminal.',
        permissionMode: 'manualBypass',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: opened.turnId,
        marker: 'Terminal opened.',
        afterIndex: openCursor,
      });
      const commandItemIds = await protocolProbe.readCommandItemIds();
      expect(commandItemIds).toHaveLength(1);

      const writeCursor = fixture.client.markEvents();
      const written = await fixture.client.runChat(liveCodexRunRequest({
        chatId,
        command: 'Write twice to the scripted interactive terminal.',
        permissionMode: 'manualBypass',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: written.turnId,
        marker: reply,
        afterIndex: writeCursor,
      });

      const approvals = (await protocolProbe.readApprovalRequestDetails())
        .filter((entry) => entry.kind === 'writeStdin');
      expect(approvals).toHaveLength(2);
      expect(approvals.map((entry) => entry.approvalId)).toEqual([
        'stdin_first',
        'stdin_second',
      ]);
      expect(new Set(approvals.map((entry) => entry.approvalId)).size).toBe(2);
      expect(approvals.map((entry) => entry.itemId)).toEqual([
        commandItemIds[0],
        commandItemIds[0],
      ]);
      expect(await protocolProbe.readResolvedApprovalIndexes()).toEqual([0, 1, 2]);
      expect(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'permission-request'))
        .toEqual([]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment,
      prepareWorkspace: async (directories) => {
        await testEnvironment.prepareWorkspace(directories);
        await protocolProbe.prepareWorkspace(directories);
      },
    });
  }, 120_000);
});

function expectExecutions(
  transcript: Awaited<ReturnType<GarconTestClient['getMessages']>>,
  command: string,
  marker: string,
  toolIds: string[],
) {
  const commands = messagesOfType(transcript.messages, 'bash-tool-use');
  expect(commands.map((message) => ({ toolId: message.toolId, command: message.command })))
    .toEqual(toolIds.map((toolId) => ({ toolId, command })));
  const results = messagesOfType(transcript.messages, 'tool-result');
  expect(results.map((message) => message.toolId)).toEqual(toolIds);
  const executions = commands.map((bash) => {
    const result = results.find((message) => message.toolId === bash.toolId);
    if (!result) throw new Error(`Codex execution ${bash.toolId} has no result.`);
    return {
      toolId: bash.toolId,
      command: bash.command,
      content: result.content,
      isError: result.isError,
    };
  });
  expect(executions.filter((execution) => !execution.isError)).toEqual([{
    toolId: toolIds[toolIds.length - 1],
    command,
    content: { raw: marker },
    isError: false,
  }]);
  return executions;
}
