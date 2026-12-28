import { access, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type {
  ChatMessagesMessage,
  ChatSessionStoppedMessage,
} from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage as ServerWsMessage } from '../../../contract/ws-protocol.js';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  chatCompletionsText,
  chatCompletionsToolUse,
  type RecordedChatCompletionsRequest,
} from '../../support/fake-chat-completions-model.js';
import {
  withIntegrationFixture,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  holdOpenCodeTurnAfterTool,
  openCodeNativeSession,
  readOpenCodeSessionRows,
  readExecutionSupervisorStates,
  nativeServiceHeaders,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  waitForSupervisorExit,
  waitForOpenCodeSteer,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import {
  linuxProcessStartTimeTicks,
  processIdentityAlive,
  type OpenCodeProcessIdentity,
  type OpenCodeProcessState,
} from '../../support/opencode-process-supervisor.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

const describeOnLinux = process.platform === 'linux' ? describe : describe.skip;

describeOnLinux('scripted OpenCode interrupt lifecycle', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('stops a held active model turn exactly once and recovers on the next turn', async () => {
    const testEnvironment = requireEnvironment();
    const stoppedReply = marker('SHOULD_NOT_COMPLETE');
    const recoveryReply = marker('RECOVERY_REPLY');
    const stoppedPrompt = marker('HELD_PROMPT');
    const recoveryPrompt = marker('RECOVERY_PROMPT');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(stoppedReply)]);

    await withIntegrationFixture('opencode-interrupt-held-turn', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const start = scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: stoppedPrompt,
      });
      const active = await fixture.client.startChat(start);
      if (!active.turnId) throw new Error('OpenCode start response omitted its turn id.');
      const heldRequest = await held.requested;
      expect(heldRequest.lastUserText).toBe(stoppedPrompt);

      const stopCursor = fixture.client.markEvents();
      const stopped = await fixture.client.stopChat({
        clientRequestId: crypto.randomUUID(),
        chatId,
      });
      expect(stopped.outcome).toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ChatSessionStoppedMessage =>
          event.type === 'chat-session-stopped'
          && event.chatId === chatId
          && event.intent === 'stop',
        'opencode stop confirmation',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await waitForInterruptedTurn(fixture.client, chatId, active.turnId, stopCursor);
      expectOpenCodeStoppedTurnEventOrder(
        fixture.client.eventsSince(stopCursor),
        chatId,
        active.turnId,
      );
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      expect(probeTranscriptLedger(ledger).at(-1)).toMatchObject({
        kind: 'run-ended', value: { outcome: 'interrupted', origin: 'core' },
      });
      expect((await fixture.client.getMessages(chatId)).resendCandidates.map(({ content }) => content))
        .toEqual([stoppedPrompt]);

      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const resume = scriptedOpenCodeRunRequest({
        chatId,
        command: recoveryPrompt,
      });
      const recovery = await fixture.client.runChat(resume);
      await waitForModelRequestAbort(heldRequest);
      held.release();
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      expect(testEnvironment.model.requests().map(({ lastUserText }) => lastUserText))
        .toEqual([stoppedPrompt, `${stoppedPrompt}\n\n${recoveryPrompt}`]);
      expect(probeTranscriptLedger(ledger).filter(({ kind }) => kind === 'user-input').map(({ clientMessageId }) => clientMessageId))
        .toEqual([start.clientMessageId, resume.clientMessageId]);
      const settled = await fixture.client.getMessages(chatId);
      expect(userContents(settled.messages)).toEqual([stoppedPrompt, recoveryPrompt]);
      expect(settled.resendCandidates).toEqual([]);

      expect(fixture.client.eventsSince(stopCursor).some((event) =>
        event.type === 'chat-messages'
        && event.chatId === chatId
        && event.messages.some((entry) =>
          entry.message.type === 'assistant-message'
          && entry.message.content.includes(stoppedReply))
      )).toBe(false);
      expect(assistantContents(settled.messages).join('\n'))
        .not.toContain(stoppedReply);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('stops an active shell tool and preserves the stopped transcript shape', async () => {
    const testEnvironment = requireEnvironment();
    const stoppedReply = marker('TOOL_SHOULD_NOT_COMPLETE');
    const recoveryReply = marker('TOOL_RECOVERY_REPLY');
    const stoppedPrompt = marker('TOOL_STOPPED_PROMPT');
    const command = [
      'sleep 30 & child=$!',
      'printf "%s %s" "$$" "$child" > stop-pids.marker',
      'touch stop-started.marker',
      'wait "$child"',
      'touch stop-completed.marker',
    ].join('; ');
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_stopped_tool', 'shell', {
      command,
    })]);
    testEnvironment.model.scriptTurn([chatCompletionsText(stoppedReply)]);

    await withIntegrationFixture('opencode-interrupt-active-tool', async (fixture) => {
      const chatId = fixture.newChatId();
      const active = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: stoppedPrompt,
      }));
      if (!active.turnId) throw new Error('OpenCode start response omitted its turn id.');
      await waitForFile(join(fixture.dirs.project, 'stop-started.marker'));
      const processIds = (await readFile(
        join(fixture.dirs.project, 'stop-pids.marker'),
        'utf8',
      )).trim().split(/\s+/).map(Number);
      const processIdentities = processIds.map((pid) => ({
        pid,
        startTimeTicks: linuxProcessStartTimeTicks(pid),
      }));
      expect(processIdentities.every((identity) =>
        processIdentityAlive(identity.pid, identity.startTimeTicks)
      )).toBe(true);

      const stopCursor = fixture.client.markEvents();
      const stopped = await fixture.client.stopChat({
        clientRequestId: crypto.randomUUID(),
        chatId,
      });
      expect(stopped.outcome).toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ChatSessionStoppedMessage =>
          event.type === 'chat-session-stopped'
          && event.chatId === chatId
          && event.intent === 'stop',
        'opencode stop confirmation',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await waitForInterruptedTurn(fixture.client, chatId, active.turnId, stopCursor);
      expectOpenCodeStoppedTurnEventOrder(
        fixture.client.eventsSince(stopCursor),
        chatId,
        active.turnId,
      );
      await waitForProcessesExit(processIdentities);
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage =>
          event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some((entry) =>
            entry.message.type === 'bash-tool-use'
            && entry.message.command === command),
        'OpenCode aborted tool publication',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(await rejectionOf(access(join(fixture.dirs.project, 'stop-completed.marker')))).toMatchObject({ code: 'ENOENT' });

      const stoppedTranscript = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(stoppedTranscript)).toContain(stoppedPrompt);
      expect(assistantContents(stoppedTranscript).join('\n')).not.toContain(stoppedReply);
      expect(messagesOfType(stoppedTranscript, 'error')).toEqual([]);
      expectAbortedToolRows(stoppedTranscript, command);
      const native = await openCodeNativeSession(fixture, chatId);
      const rows = readOpenCodeSessionRows(native);
      const toolPart = rows.parts.find((row) => row.data.type === 'tool');
      expect(toolPart?.data.name).toBe('shell');
      expect(JSON.stringify(toolPart?.data.state)).toContain(command.slice(0, 24));
      expect(rows.messages.at(-1)?.data).toMatchObject({ type: 'idle', outcome: 'interrupted' });

      const previousSupervisors = await readExecutionSupervisorStates(fixture);
      expect(previousSupervisors).toHaveLength(1);
      await fixture.restartGarcon({
        beforeStart: () => waitForSupervisorExit(previousSupervisors),
      });
      const restored = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(restored)).toContain(stoppedPrompt);
      expect(assistantContents(restored).join('\n')).not.toContain(stoppedReply);
      expect(messagesOfType(restored, 'error')).toEqual([]);
      expectAbortedToolRows(restored, command);

      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(reloaded)).toContain(stoppedPrompt);
      expect(assistantContents(reloaded).join('\n')).not.toContain(stoppedReply);
      expect(messagesOfType(reloaded, 'error')).toEqual([]);
      expectAbortedToolRows(reloaded, command);

      testEnvironment.model.reset();
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: marker('TOOL_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('kills the provider process tree before replacing a crashed Garcon', async () => {
    const testEnvironment = requireEnvironment();
    const command = [
      "trap '' TERM",
      'sleep 30 & child=$!',
      'printf "%s %s" "$$" "$child" > crash-pids.marker',
      'touch crash-started.marker',
      'wait "$child"',
      'touch crash-completed.marker',
    ].join('; ');
    testEnvironment.model.scriptTurn([chatCompletionsToolUse('call_crash_tool', 'shell', {
      command,
    })]);

    await withIntegrationFixture('opencode-crash-active-tool', async (fixture) => {
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: fixture.newChatId(),
        projectPath: fixture.dirs.project,
        command: marker('CRASH_TOOL_PROMPT'),
      }));
      await waitForFile(join(fixture.dirs.project, 'crash-started.marker'));
      const processIds = (await readFile(
        join(fixture.dirs.project, 'crash-pids.marker'),
        'utf8',
      )).trim().split(/\s+/).map(Number);
      const processIdentities = processIds.map((pid) => ({
        pid,
        startTimeTicks: linuxProcessStartTimeTicks(pid),
      }));
      expect(processIdentities.every((identity) =>
        processIdentityAlive(identity.pid, identity.startTimeTicks)
      )).toBe(true);

      const crashedSupervisors = await waitForRecordedProviderProcessTree(
        fixture,
        processIdentities,
      );
      await fixture.crashAndRestartGarcon({
        beforeStart: async () => {
          await waitForSupervisorExit(crashedSupervisors);
          expect(processIdentities.every((identity) =>
            !processIdentityAlive(identity.pid, identity.startTimeTicks)
          )).toBe(true);
          expect(await rejectionOf(access(join(fixture.dirs.project, 'crash-completed.marker')))).toMatchObject({ code: 'ENOENT' });
        },
      });

      testEnvironment.model.reset();
      const recoveryReply = marker('CRASH_TOOL_RECOVERY_REPLY');
      const recoveryPrompt = marker('CRASH_TOOL_RECOVERY_PROMPT');
      const recovered = Promise.withResolvers<void>();
      for (let i = 0; i < 2; i++) {
        testEnvironment.model.scriptTurn((request) => {
          if (request.lastUserText === recoveryPrompt) return [chatCompletionsText(recoveryReply)];
          if (request.lastUserText?.includes('server restarted')) recovered.resolve();
          return [chatCompletionsText('Native tool recovery')];
        });
      }
      const recoveryChatId = fixture.newChatId();
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: recoveryChatId,
        projectPath: fixture.dirs.project,
        command: recoveryPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: recoveryChatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      await recovered.promise;
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  for (const stop of [false, true]) {
    test(`a background shell ${stop ? 'stops with its parent' : 'reports on the original turn'}`, async () => {
      const { model } = requireEnvironment();
      const standby = marker('SHELL_STANDBY');
      const result = marker('SHELL_RESULT');
      const response = marker('SHELL_REPLY');
      const started = Promise.withResolvers<AbortSignal>();
      const release = Promise.withResolvers<void>();
      const gate = Bun.serve({
        hostname: '127.0.0.1', port: 0, idleTimeout: 0,
        async fetch(request) {
          started.resolve(request.signal);
          await release.promise;
          return new Response(result);
        },
      });
      model.scriptTurn([chatCompletionsToolUse('call_background_shell', 'shell', {
        command: `curl -fsS --max-time 60 http://127.0.0.1:${gate.port}/`, background: true,
      })]);
      model.scriptTurn([chatCompletionsText(standby)]);
      model.scriptTurn([chatCompletionsText(response)]);
      try {
        await withIntegrationFixture('opencode-background-shell', async fixture => {
          const { client } = fixture;
          const chatId = fixture.newChatId();
          const cursor = client.markEvents();
          const turn = await client.startChat(scriptedOpenCodeStartRequest({
            chatId, projectPath: fixture.executionDirs.project, command: 'Run the background shell.',
          }));
          await waitForIdleParent(fixture, chatId, cursor, standby);
          const signal = await started.promise;
          if (stop) {
            const beforeStop = client.markEvents();
            await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
            await waitForInterruptedTurn(client, chatId, turn.turnId, beforeStop);
            const afterIndex = client.markEvents();
            const resume = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'After shell stop.' }));
            await waitForVisibleResponse({ fixture, chatId, turnId: resume.turnId, marker: response, afterIndex });
            expect(signal.aborted).toBe(true);
            expect(model.requests().at(-1)?.lastUserText).toBe('After shell stop.');
          } else {
            release.resolve();
            await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: response, afterIndex: cursor });
            const report = model.requests().at(-1)?.lastUserText;
            expect(report).toContain('<background-result kind="shell"');
            expect(report).toContain(result);
          }
          expect(model.requests()).toHaveLength(3);
          model.assertSettled();
        }, withScriptedOpenCode());
      } finally {
        release.resolve();
        gate.stop(true);
      }
    }, 120_000);
  }

  test('stops active parent, child and grandchild executions before resuming', async () => {
    environment?.dispose();
    environment = startScriptedOpenCodeTestEnvironment({ nestedTaskAgent: true, subagentDepth: 2 });
    const { model } = environment;
    const reply = marker('NESTED_RESUME');
    const delegate = (id: string) => chatCompletionsToolUse(id, 'subagent', {
      agent: 'scripted-nested', description: 'Nested task', prompt: 'Hold until stopped.',
    });
    const release = Promise.withResolvers<void>();
    const allRunning = Promise.withResolvers<void>();
    const running = new Map<string, RecordedChatCompletionsRequest>();
    model.scriptTurn([delegate('call_parent')]);
    let child: string | null = null;
    for (let i = 0; i < 4; i++) {
      model.scriptTurn(async request => {
        if (request.parentSessionIdHeader && !child) {
          child = request.sessionIdHeader;
          return [delegate('call_child')];
        }
        running.set(request.sessionIdHeader!, request);
        if (running.size === 3) allRunning.resolve();
        await release.promise;
        return [chatCompletionsText('Unexpected task completion')];
      });
    }
    await withIntegrationFixture('opencode-stop-nested', async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const turn = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Run the nested task.',
      }));
      try {
        await allRunning.promise;
        const cursor = client.markEvents();
        const verifyResume = scriptResumeAfterChildStop(model, 'After nested stop.', reply, release.promise);
        await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        await waitForInterruptedTurn(client, chatId, turn.turnId, cursor);
        const afterIndex = client.markEvents();
        const resume = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'After nested stop.' }));
        await waitForVisibleResponse({ fixture, chatId, turnId: resume.turnId, marker: reply, afterIndex });
        await Promise.all([...running.values()].map(waitForModelRequestAbort));
        await verifyResume(child);
        model.assertSettled();
      } finally {
        release.resolve();
      }
    }, withScriptedOpenCode());
  }, 120_000);

  test('stops a child woken by a nested report after its original job settled', async () => {
    environment?.dispose();
    environment = startScriptedOpenCodeTestEnvironment({ nestedTaskAgent: true, subagentDepth: 2 });
    const { model } = environment;
    const delegate = (id: string) => chatCompletionsToolUse(id, 'subagent', {
      agent: 'scripted-nested', description: 'Nested task', prompt: 'Delegate then return.',
    });
    const first = marker('PARENT_IDLE');
    const second = marker('FIRST_REPORT_RECEIVED');
    const reply = marker('RESUMED');
    const parentIdle = Promise.withResolvers<void>();
    const parentReceived = Promise.withResolvers<void>();
    const woken = Promise.withResolvers<RecordedChatCompletionsRequest>();
    const release = Promise.withResolvers<void>();
    let child: string | null = null;
    let reported = false;
    model.scriptTurn([delegate('call_parent')]);
    for (let i = 0; i < 6; i++) {
      model.scriptTurn(async request => {
        if (!request.parentSessionIdHeader) {
          return [chatCompletionsText(request.lastUserText?.includes('<background-result') ? second : first)];
        }
        if (!child) {
          child = request.sessionIdHeader;
          return [delegate('call_child')];
        }
        if (request.sessionIdHeader !== child) {
          await parentReceived.promise;
          return [chatCompletionsText('Nested answer')];
        }
        if (!reported) {
          reported = true;
          await parentIdle.promise;
          return [chatCompletionsText('First answer')];
        }
        woken.resolve(request);
        await release.promise;
        return [chatCompletionsText('Unexpected completion')];
      });
    }
    await withIntegrationFixture('opencode-stop-woken-child', async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Run the nested task.',
      }));
      try {
        await waitForIdleParent(fixture, chatId, cursor, first);
        parentIdle.resolve();
        await waitForIdleParent(fixture, chatId, cursor, second);
        parentReceived.resolve();
        const held = await woken.promise;
        expect(held.lastUserText).toContain('<background-result');
        const verifyResume = scriptResumeAfterChildStop(model, 'Next turn.', reply, release.promise);
        const stopCursor = client.markEvents();
        expect(await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
          .toMatchObject({ outcome: 'interrupt-requested' });
        await waitForInterruptedTurn(client, chatId, turn.turnId, stopCursor);
        await waitForModelRequestAbort(held);
        const afterIndex = client.markEvents();
        const resume = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'Next turn.' }));
        await waitForVisibleResponse({ fixture, chatId, turnId: resume.turnId, marker: reply, afterIndex });
        await verifyResume(child);
      } finally {
        parentIdle.resolve();
        parentReceived.resolve();
        release.resolve();
      }
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('steers and stops a parent waiting for a background child report', async () => {
    const { model } = requireEnvironment();
    const child = Promise.withResolvers<RecordedChatCompletionsRequest>();
    const release = Promise.withResolvers<void>();
    const standby = marker('WAITING_FOR_CHILD');
    const steering = marker('STEER_WHILE_WAITING');
    const steered = marker('STEERED_PARENT');
    const next = marker('NEXT_TURN');
    model.scriptTurn([chatCompletionsToolUse('call_background', 'subagent', {
      agent: 'general', description: 'Return a marker', prompt: 'Wait for a marker.',
    })]);
    for (let i = 0; i < 3; i++) {
      model.scriptTurn(async request => {
        if (request.parentSessionIdHeader) {
          child.resolve(request);
          await release.promise;
          return [chatCompletionsText('Unexpected child result')];
        }
        return [chatCompletionsText(request.lastUserText?.includes(steering) ? steered : standby)];
      });
    }
    await withIntegrationFixture('opencode-stop-waiting-parent', async fixture => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Run the child task.',
      }));
      try {
        await waitForIdleParent(fixture, chatId, cursor, standby);
        const held = await child.promise;
        const stricter = await client.fetch('/api/v1/chats/execution-settings', {
          method: 'PATCH',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ chatId, permissionMode: 'default' }),
        });
        expect(stricter.ok).toBe(false);
        expect(await stricter.text()).toContain('Stop the turn before you choose a stricter permission mode');
        expect(await client.steer({
          chatId, content: steering, clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(),
        })).toMatchObject({ status: 'accepted', turnId: turn.turnId });
        await waitForIdleParent(fixture, chatId, cursor, steered);
        const verifyResume = scriptResumeAfterChildStop(model, 'Next turn.', next, release.promise);
        const stopCursor = client.markEvents();
        expect(await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
          .toMatchObject({ outcome: 'interrupt-requested' });
        await waitForInterruptedTurn(client, chatId, turn.turnId, stopCursor);
        const afterIndex = client.markEvents();
        const resume = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'Next turn.' }));
        await waitForVisibleResponse({ fixture, chatId, turnId: resume.turnId, marker: next, afterIndex });
        await waitForModelRequestAbort(held);
        await verifyResume(held.sessionIdHeader);
      } finally {
        release.resolve();
      }
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('stops before two pending steers and resumes without native redelivery', async () => {
    const { model } = requireEnvironment();
    const prompt = marker('ACTIVE');
    const steers = [marker('FIRST_STEER'), marker('SECOND_STEER')];
    const recoveryPrompt = marker('RESUME');
    const recoveryReply = marker('RESUMED');
    await withIntegrationFixture('opencode-stop-pending-steers', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const held = holdOpenCodeTurnAfterTool(fixture, model, [chatCompletionsText(marker('UNREACHABLE'))], chatId);
      const active = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: prompt,
      }));
      const request = await held.requested;
      try {
        for (const content of steers) {
          expect(await client.steer({
            chatId, content, clientMessageId: crypto.randomUUID(), clientRequestId: crypto.randomUUID(),
          })).toMatchObject({ status: 'accepted', turnId: active.turnId });
          await waitForOpenCodeSteer(fixture, chatId, content);
        }
        const stopCursor = client.markEvents();
        expect(await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
          .toMatchObject({ outcome: 'interrupt-requested' });
        await client.waitForProcessing(chatId, false, { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
        await waitForModelRequestAbort(request);
      } finally {
        held.release();
      }
      model.reset();
      model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const { resendCandidates } = await client.getMessages(chatId);
      expect(resendCandidates.map(({ content }) => content)).toEqual(steers);
      const afterIndex = client.markEvents();
      const next = await client.runChat({
        ...scriptedOpenCodeRunRequest({ chatId, command: recoveryPrompt }),
        excludedResendOrdinals: resendCandidates.map(({ ordinal }) => ordinal),
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: recoveryReply, afterIndex });
      const native = await openCodeNativeSession(fixture, chatId);
      const users = readOpenCodeSessionRows(native).messages.filter(row => row.data.type === 'user');
      expect(users.map(row => row.data.text)).toEqual([prompt, recoveryPrompt]);
      expect(model.requests()).toHaveLength(3);
      const recovery = model.requests()[2]!;
      expect(recovery.lastUserText).toContain(recoveryPrompt);
      for (const steer of steers) expect(JSON.stringify(recovery.body.messages)).not.toContain(steer);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

describeOnLinux('scripted OpenCode unrequested native abort', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('surfaces the failure and recovers on the next turn', async () => {
    const testEnvironment = requireEnvironment();
    const initialReply = marker('INTERRUPT_INITIAL_REPLY');
    const interruptedPrompt = marker('INTERRUPTED_PROMPT');
    const interruptedReply = marker('INTERRUPTED_REPLY');
    const recoveryReply = marker('INTERRUPT_RECOVERY_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(initialReply)]);

    await withIntegrationFixture('opencode-unrequested-native-abort', async (fixture) => {
      const chatId = fixture.newChatId();
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('INTERRUPT_INITIAL_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: initial.turnId,
        marker: initialReply,
        afterIndex: initialCursor,
      });

      const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(interruptedReply)]);
      const active = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: interruptedPrompt,
      }));
      await held.requested;

      const native = await openCodeNativeSession(fixture, chatId);
      const interruptedCursor = fixture.client.markEvents();
      try {
        await abortOpenCodeSessionOutOfBand(fixture, native.agentSessionId);
      } finally {
        held.release();
      }

      const terminal = await fixture.client.waitForTurnTerminal(chatId, active.turnId, {
        afterIndex: interruptedCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal).toMatchObject({
        type: 'agent-run-failed',
        error: 'OpenCode interrupted the turn',
      });
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: interruptedCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(fixture.client.eventsSince(interruptedCursor).filter((event) =>
        (event.type === 'agent-run-failed' || event.type === 'agent-run-finished')
        && event.chatId === chatId
        && event.turnId === active.turnId
      )).toHaveLength(1);
      expect(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'error'))
        .toHaveLength(1);

      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(reloaded)).toContain(interruptedPrompt);
      expect(messagesOfType(reloaded, 'error')).toEqual([]);

      testEnvironment.model.reset();
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: marker('INTERRUPT_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      expect(assistantContents((await fixture.client.getMessages(chatId)).messages).join('\n'))
        .not.toContain(interruptedReply);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

function expectAbortedToolRows(
  messages: readonly TranscriptMessage[],
  command: string,
): void {
  const tools = messagesOfType(messages, 'bash-tool-use').filter(
    (message) => message.command === command,
  );
  expect(tools).toHaveLength(1);
  const results = messagesOfType(messages, 'tool-result').filter(
    (message) => message.toolId === tools[0]?.toolId,
  );
  expect(results).toHaveLength(1);
  expect(results[0]?.isError).toBe(true);
  expect(JSON.stringify(results[0]?.content)).toContain('Command interrupted by the user');
}

function scriptResumeAfterChildStop(
  model: ScriptedOpenCodeTestEnvironment['model'],
  prompt: string,
  reply: string,
  release: Promise<void>,
) {
  const beforeStop = model.requests().length;
  model.scriptTurn(async request => {
    if (request.lastUserText === prompt) return [chatCompletionsText(reply)];
    model.scriptTurn([chatCompletionsText(reply)]);
    await release;
    return [chatCompletionsText('Unexpected cancellation result')];
  });
  return async (childId: string | null) => {
    expect(childId).toBeTruthy();
    const requests = model.requests().slice(beforeStop);
    if (requests.length === 2) {
      const cancellation = requests[0];
      expect(cancellation.lastUserText).toContain(`<background-result kind="subagent" sessionID="${childId}" state="cancelled"`);
      await waitForModelRequestAbort(cancellation);
    } else {
      expect(requests).toHaveLength(1);
    }
    expect(requests.at(-1)?.lastUserText).toBe(prompt);
  };
}

async function waitForIdleParent(fixture: IntegrationFixture, chatId: string, cursor: number, text: string) {
  await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content.includes(text)),
    'parent response before background result', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
  const native = await openCodeNativeSession(fixture, chatId);
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (readOpenCodeSessionRows(native).messages.at(-1)?.data.type !== 'idle') {
    if (Date.now() >= deadline) throw new Error('Parent did not finish its execution.');
    await Bun.sleep(20);
  }
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_INTERRUPT_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function abortOpenCodeSessionOutOfBand(
  fixture: IntegrationFixture,
  agentSessionId: string,
): Promise<void> {
  const supervisors = (await readExecutionSupervisorStates(fixture))
    .filter((state) => state.status === 'running');
  if (supervisors.length !== 1 || !supervisors[0].backendUrl) {
    throw new Error('Expected one running proxied OpenCode supervisor with a backend URL.');
  }
  const endpoint = new URL(
    `/api/session/${encodeURIComponent(agentSessionId)}/interrupt`,
    supervisors[0].backendUrl,
  );

  const response = await fetch(endpoint, {
    method: 'POST',
    headers: await nativeServiceHeaders(fixture),
    signal: AbortSignal.timeout(LIVE_TURN_TIMEOUT_MS),
  });
  if (!response.ok) {
    throw new Error(`OpenCode native abort failed with HTTP ${response.status}.`);
  }
  if ((await response.json() as { interrupted: boolean }).interrupted !== true) {
    throw new Error('OpenCode native abort was not acknowledged.');
  }
}

function expectOpenCodeStoppedTurnEventOrder(
  events: readonly ServerWsMessage[],
  chatId: string,
  turnId: string,
): void {
  const stopping = events.findIndex((event) =>
    event.type === 'chat-processing-updated'
    && event.chatId === chatId
    && event.phase === 'stopping');
  const idle = events.findIndex((event) =>
    event.type === 'chat-processing-updated'
    && event.chatId === chatId
    && event.phase === null);
  const stopped = events.findIndex((event) =>
    event.type === 'chat-session-stopped'
    && event.chatId === chatId
    && event.intent === 'stop'
    && event.outcome === 'interrupt-requested');
  const interruption = events.findIndex((event) =>
    event.type === 'chat-messages'
    && event.chatId === chatId
    && event.turnId === turnId);

  expect(interruption).toBeGreaterThanOrEqual(0);
  expect(stopped).toBeGreaterThan(interruption);
  expect(idle).toBeGreaterThanOrEqual(0);
  if (stopping >= 0) expect(idle).toBeGreaterThan(stopping);
  expect(idle).toBeGreaterThan(stopped);
  expect(events).not.toContainEqual(expect.objectContaining({
    type: 'agent-run-failed',
    chatId,
    turnId,
  }));
}

async function waitForModelRequestAbort(request: RecordedChatCompletionsRequest): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (request.abortedAt !== null) return;
    await Bun.sleep(25);
  }
  throw new Error('OpenCode never closed the aborted turn model request.');
}

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      await access(path);
      return;
    } catch {
      await Bun.sleep(25);
    }
  }
  throw new Error(`OpenCode never created ${path}.`);
}

async function waitForProcessesExit(
  identities: Array<{ pid: number; startTimeTicks: string | null }>,
): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (identities.every((identity) =>
      !processIdentityAlive(identity.pid, identity.startTimeTicks)
    )) return;
    await Bun.sleep(25);
  }
  const survivors = identities.filter((identity) =>
    processIdentityAlive(identity.pid, identity.startTimeTicks)
  ).map(({ pid }) => pid);
  throw new Error(`OpenCode shell processes survived abort: ${survivors.join(', ')}`);
}

async function waitForRecordedProviderProcessTree(
  fixture: IntegrationFixture,
  identities: Array<{ pid: number; startTimeTicks: string | null }>,
): Promise<OpenCodeProcessState[]> {
  const expected = identities.filter((identity): identity is OpenCodeProcessIdentity =>
    identity.startTimeTicks !== null);
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const states = await readExecutionSupervisorStates(fixture);
    const recorded = states.flatMap((state) => state.providerOwnedProcesses);
    if (expected.every((identity) => recorded.some((candidate) =>
      candidate.pid === identity.pid && candidate.startTimeTicks === identity.startTimeTicks
    ))) return states;
    await Bun.sleep(25);
  }
  throw new Error(
    `OpenCode supervisor never recorded tool identities ${expected.map(({ pid }) => pid).join(', ')}.`,
  );
}
