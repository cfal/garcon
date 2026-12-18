import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import type { AgentRunCommandRequest, AgentTurnCommandResponse, SteerCommandRequest } from '../../../contract/chat-command-contracts.js';
import { userContents } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { cliConfigDir, cliConnectionArguments, cliRuntime, setExecutorCliPolicy, spawnCli, withCliFixture } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { controllerToWorkerDirection } from '../../support/executor-bulk-fixture.js';
import { executionBackend } from '../../support/execution-backend.js';
import { invokeCliProbe } from '../../support/ipc-cli-probe.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { createLiveCodexProtocolProbe } from '../../support/live-codex-protocol-probe.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';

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
        const requestCursor = testEnvironment.model.markRequests();
        const strict = await runCli([...cliConnectionArguments(fixture), 'resume', chatId, marker('CLI_SYNC_BUSY')]);
        const delegated = fixture.client.executorId !== 'local';
        expect(strict, strict.stderr).toMatchObject({ exitCode: delegated ? 3 : 2, stdout: '' });
        expect(strict.stderr).toContain(delegated ? 'HTTP 409, SESSION_BUSY' : 'HTTP 422, EXPLICIT_BYPASS_REQUIRED');
        expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        expect(testEnvironment.model.requestsSince(requestCursor)).toEqual([]);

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

      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: releaseCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      if (fixture.client.executorId !== 'local') {
        const syncResume = [...cliConnectionArguments(fixture), 'resume', chatId];
        const requestCursor = testEnvironment.model.markRequests();
        const syncIdle = await runCli([...syncResume, marker('CLI_SYNC_IDLE_BYPASS')]);
        expect(syncIdle, syncIdle.stderr).toMatchObject({ exitCode: 2, stdout: '' });
        expect(syncIdle.stderr).toContain('HTTP 422, EXPLICIT_BYPASS_REQUIRED');
        expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        expect(testEnvironment.model.requestsSince(requestCursor)).toEqual([]);
      }

      const prompts = [firstPrompt, steerPrompt];
      for (const [verb, options] of [
        ['resume-async', ['--allow-steer']],
        ['resume-async', []],
        ['resume', ['--permissions', 'bypassPermissions']],
      ] as const) {
        const prompt = marker('CLI_IDLE');
        const reply = marker('CLI_IDLE_REPLY');
        testEnvironment.model.scriptTurn([codexAssistantMessage(reply)]);
        const cursor = fixture.client.markEvents();
        const requestCursor = testEnvironment.model.markRequests();
        const result = await runCli([
          ...cliConnectionArguments(fixture), verb, chatId, '--json',
          ...options, prompt,
        ]);
        expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
        const envelope = JSON.parse(result.stdout);
        const { turnId, clientRequestId } = envelope.receipt;
        expect(turnId).toBeString();
        expect(clientRequestId).toBeString();
        expect(turnId).not.toBe(firstTurnId);
        expect(envelope).toMatchObject({ command: verb, delivery: 'new-turn', receipt: { chatId, status: 'accepted' } });
        if (verb === 'resume') {
          expect(envelope.turnReceipt).toMatchObject({
            chatId, turnId, clientRequestId, state: 'completed', output: { availability: 'available', text: reply },
          });
        } else {
          expect(envelope).not.toHaveProperty('turnReceipt');
        }
        const wait = { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await fixture.client.waitForTurnTerminal(chatId, turnId, wait)).type);
        await fixture.client.waitForProcessing(chatId, false, wait);
        const snapshot = await fixture.client.getChatSnapshot(chatId);
        expect(snapshot.chat.permissionMode).toBe('bypassPermissions');
        expect(snapshot.control.queue.entries).toEqual([]);
        expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
        expect(testEnvironment.model.requestsSince(requestCursor)[0]?.lastUserText).toContain(prompt);
        prompts.push(prompt);
        expect(userContents((await fixture.client.getMessages(chatId)).messages)).toEqual(prompts);
      }
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
      namedWorkspace: WORKSPACE,
    });
  }, 120_000);

  test.skipIf(executionBackend() === 'local')('a denied receipt identifies the one accepted turn without stopping it', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const { model, serverEnvironment, prepareWorkspace } = environment;
    const initial = marker('INITIAL');
    const prompt = marker('ACCEPTED');
    model.scriptTurn([codexAssistantMessage(marker('INITIAL_REPLY'))]);
    const held = model.scriptHeldTurn([codexAssistantMessage(marker('ACCEPTED_REPLY'))]);
    try {
      await withCliFixture('garcon-cli-denied-receipt', async fixture => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const firstCursor = client.markEvents();
        const first = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: initial, permissionMode: 'manualBypass',
        }));
        const firstWait = { afterIndex: firstCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(chatId, first.turnId, firstWait)).type);
        await client.waitForProcessing(chatId, false, firstWait);
        await setExecutorCliPolicy(client, client.executorId, {
          mode: 'custom', scope: 'this-executor',
          rules: { chat_metadata: 'allow', transcripts: 'allow', execution: 'allow', control: 'deny' },
        });

        const cursor = client.markEvents();
        const requests = model.markRequests();
        const args = cliConnectionArguments(fixture);
        const denied = await runCli([...args, 'resume', chatId, '--permissions', 'manualBypass', '--json', prompt]);
        expect(denied, denied.stderr).toMatchObject({ exitCode: 3, stdout: '' });
        expect(denied.stderr).toContain('HTTP 403, CLI_ACCESS_DENIED');
        expect(denied.stderr).toContain('Execution may continue. Inspect this exact turn before resubmitting.');
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'Accepted prompt did not reach Codex');
        const busy = await runCli([...args, 'resume-async', chatId, '--allow-steer', marker('DENIED_STEER')]);
        expect(busy, busy.stderr).toMatchObject({ exitCode: 3, stdout: '' });
        expect(busy.stderr).toContain('HTTP 403, CLI_ACCESS_DENIED');
        expect(busy.stderr).not.toContain('Garcon accepted');
        held.release();
        const wait = { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        const terminal = await client.waitForTurnTerminal(chatId, undefined, wait);
        expectFinished(terminal.type);
        expect(terminal.turnId).not.toBe(first.turnId);
        expect(denied.stderr).toContain(`Garcon accepted chatId=${chatId} turnId=${terminal.turnId}.`);
        await client.waitForProcessing(chatId, false, wait);
        expect(model.requestsSince(requests)).toHaveLength(1);
        expect(model.requestsSince(requests)[0]?.lastUserText).toContain(prompt);
        const snapshot = await client.getChatSnapshot(chatId);
        expect(snapshot.chat.permissionMode).toBe('manualBypass');
        expect(snapshot.control.queue.entries).toEqual([]);
        expect(userContents((await client.getMessages(chatId)).messages)).toEqual([initial, prompt]);

        const inherited = marker('ASYNC_WITHOUT_CONTROL');
        model.scriptTurn([codexAssistantMessage(marker('ASYNC_REPLY'))]);
        const idleCursor = client.markEvents();
        const result = await runCli([...args, 'resume-async', chatId, '--json', inherited]);
        expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
        const envelope = JSON.parse(result.stdout);
        expect(envelope).toMatchObject({ delivery: 'new-turn', receipt: { chatId, status: 'accepted' } });
        const idleWait = { afterIndex: idleCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(chatId, envelope.receipt.turnId, idleWait)).type);
        await client.waitForProcessing(chatId, false, idleWait);
        const after = await client.getChatSnapshot(chatId);
        expect(after.chat.permissionMode).toBe('manualBypass');
        expect(after.control.queue.entries).toEqual([]);
        expect(model.requestsSince(requests)).toHaveLength(2);
        expect(model.requestsSince(requests)[1]?.lastUserText).toContain(inherited);
        expect(userContents((await client.getMessages(chatId)).messages)).toEqual([initial, prompt, inherited]);
        model.assertSettled();
      }, { serverEnvironment, prepareWorkspace });
    } finally {
      held.release();
      model.reset();
    }
  }, 120_000);

  test.skipIf(executionBackend() === 'local')('snapshot and Run grants gate resume independently of strict Steer', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const { model, serverEnvironment, prepareWorkspace } = environment;
    const initial = marker('GRANTS');
    const guidance = marker('DIRECT_STEER');
    const held = model.scriptHeldTurn([codexAssistantMessage(marker('GRANTS_REPLY'))]);
    model.scriptTurn([codexAssistantMessage(marker('DIRECT_REPLY'))]);
    try {
      await withCliFixture('garcon-cli-grants', async fixture => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const first = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: initial, permissionMode: 'bypassPermissions',
        }));
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'Codex did not enter the held turn');
        const before = await client.getChatSnapshot(chatId);
        if (before.transcript.availability !== 'available') throw new Error('Expected a bound transcript.');
        const resumeDenied = async (expected: string[]) => {
          const requests = model.markRequests();
          const control = await client.getExecutionControl(chatId);
          const denied = await runCli([
            ...cliConnectionArguments(fixture), 'resume-async', chatId, '--allow-steer', marker('DENIED'),
          ]);
          expect(denied, denied.stderr).toMatchObject({ exitCode: 3, stdout: '' });
          expect(denied.stderr).toContain('HTTP 403, CLI_ACCESS_DENIED');
          expect(denied.stderr).not.toContain('Garcon accepted');
          expect(await client.getExecutionControl(chatId)).toEqual(control);
          expect(model.requestsSince(requests)).toEqual([]);
          expect(userContents((await client.getMessages(chatId)).messages)).toEqual(expected);
        };
        await setExecutorCliPolicy(client, client.executorId, {
          mode: 'custom', scope: 'this-executor',
          rules: { chat_metadata: 'allow', transcripts: 'allow', execution: 'deny', control: 'allow' },
        });
        await resumeDenied([initial]);
        const steer: SteerCommandRequest = {
          chatId, transcriptViewId: before.transcript.transcriptViewId, content: guidance,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), whenTurnUnavailable: 'reject',
        };
        const strict = await invokeCliProbe(cliConfigDir(fixture), 'executor', 'steer', {
          instance: before.control.serverInstanceId, body: JSON.stringify(steer),
        });
        expect(strict).toMatchObject({ status: 202, body: {
          chatId, turnId: first.turnId, commandType: 'steer', clientRequestId: steer.clientRequestId,
        } });
        held.release();
        const wait = { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(chatId, first.turnId, wait)).type);
        await client.waitForProcessing(chatId, false, wait);
        expect(model.requests().filter(request => request.lastUserText.includes(guidance))).toHaveLength(1);
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        await resumeDenied([initial, guidance]);
        for (const key of ['chat_metadata', 'transcripts']) {
          await setExecutorCliPolicy(client, client.executorId, {
            mode: 'custom', scope: 'this-executor',
            rules: { chat_metadata: 'allow', transcripts: 'allow', execution: 'allow', control: 'allow', [key]: 'deny' },
          });
          await resumeDenied([initial, guidance]);
        }
        model.assertSettled();
      }, { serverEnvironment, prepareWorkspace });
    } finally {
      held.release();
      model.reset();
    }
  }, 120_000);

  test('a turn ending between busy Run and strict Steer permits exactly one retry with the original Run identity', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const { model, serverEnvironment, prepareWorkspace } = environment;
    const initial = marker('RACE_INITIAL');
    const prompt = marker('RACE_RETRY');
    const held = model.scriptHeldTurn([codexAssistantMessage(marker('RACE_REPLY'))]);
    model.scriptTurn([codexAssistantMessage(marker('RETRY_REPLY'))]);
    try {
      await withCliFixture('garcon-cli-steer-race', async fixture => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const first = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: initial, permissionMode: 'bypassPermissions',
        }));
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'Codex did not enter the held turn');
        const before = await client.getChatSnapshot(chatId);
        if (before.transcript.availability !== 'available') throw new Error('Expected a bound transcript.');
        const { transcriptViewId } = before.transcript;
        const instance = before.control.serverInstanceId;
        const run: AgentRunCommandRequest = {
          chatId, transcriptViewId, command: prompt,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        };
        const steer: SteerCommandRequest = {
          chatId, transcriptViewId, content: prompt,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        };
        type RunReply = { status: 202; body: AgentTurnCommandResponse } | { status: 409; body: { errorCode: string } };
        const submit = () => invokeCliProbe<RunReply>(
          cliConfigDir(fixture), cliRuntime(fixture), 'raw-run', { instance, body: JSON.stringify(run) },
        );
        const requests = model.markRequests();
        expect(await submit()).toMatchObject({ status: 409, body: { errorCode: 'SESSION_BUSY' } });
        held.release();
        const wait = { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(chatId, first.turnId, wait)).type);
        await client.waitForProcessing(chatId, false, wait);
        const missed = await invokeCliProbe(cliConfigDir(fixture), cliRuntime(fixture), 'steer', {
          instance, body: JSON.stringify(steer),
        });
        expect(missed).toMatchObject({ status: 409, body: { errorCode: 'STEER_TURN_UNAVAILABLE' } });
        expect(model.requestsSince(requests)).toEqual([]);
        expect(userContents((await client.getMessages(chatId)).messages)).toEqual([initial]);
        const retryCursor = client.markEvents();
        const retry = await submit();
        expect(retry).toMatchObject({ status: 202, body: {
          chatId, commandType: 'agent-run', clientRequestId: run.clientRequestId, status: 'accepted',
        } });
        if (retry.status !== 202) throw new Error('Expected retry acceptance.');
        const turn = retry.body.turnId;
        expect(turn).toBeString();
        expect(turn).not.toBe(first.turnId);
        const retryWait = { afterIndex: retryCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(chatId, turn, retryWait)).type);
        await client.waitForProcessing(chatId, false, retryWait);
        expect(model.requestsSince(requests)).toHaveLength(1);
        expect(model.requestsSince(requests)[0]?.lastUserText).toContain(prompt);
        expect(userContents((await client.getMessages(chatId)).messages)).toEqual([initial, prompt]);
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        model.assertSettled();
      }, { serverEnvironment, prepareWorkspace });
    } finally {
      held.release();
      model.reset();
    }
  }, 120_000);

  test.skipIf(executionBackend() === 'local')('forwarded Steer cannot queue into a settling or idle bypass chat', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const backend = executionBackend();
    if (backend === 'local') throw new Error('Expected a remote executor lane.');
    const { model, prepareWorkspace } = environment;
    const serverEnvironment = { ...environment.serverEnvironment };
    const protocol = createLiveCodexProtocolProbe(serverEnvironment, { observeTerminal: true });
    const prompt = marker('QUEUE_GUARD_PROMPT');
    const requestCursor = model.markRequests();
    const held = model.scriptHeldTurn([codexAssistantMessage(marker('QUEUE_GUARD_REPLY'))]);
    let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
    try {
      await withCliFixture('garcon-cli-steer-queue-denied', async fixture => {
        const { client, executionDirs } = fixture;
        const policy = await setExecutorCliPolicy(client, client.executorId, {
          mode: 'custom', scope: 'this-executor', rules: { control: 'allow', execution: 'deny' },
        });
        expect(policy.effectiveCliPermissions.rules).toMatchObject({ control: 'allow', execution: 'deny' });
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const started = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
        }));
        if (!started.turnId) throw new Error('Codex start did not return a turn identity.');
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'Codex did not enter the held turn');
        const before = await client.getChatSnapshot(chatId);
        expect(before.chat).toMatchObject({ agentId: 'codex', permissionMode: 'bypassPermissions' });
        expect(before.processingPhase).toBe('running');
        if (before.transcript.availability !== 'available') throw new Error('Expected a bound transcript.');

        const steer: SteerCommandRequest = {
          chatId, transcriptViewId: before.transcript.transcriptViewId,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          content: marker('FORWARDED_QUEUE_FALLBACK'), whenTurnUnavailable: 'queue',
        };
        const invoke = (role: 'executor' | 'controller', input: SteerCommandRequest) => invokeCliProbe<{
          status: number; body: unknown;
        }>(cliConfigDir(fixture, role), role, 'steer', {
          instance: before.control.serverInstanceId, body: JSON.stringify(input),
        }, 5_000);
        const assertDenied = async (phase: string, input: SteerCommandRequest) => {
          const result = await invoke('executor', input);
          expect(result, phase).toMatchObject({ status: 403, body: {
            errorCode: 'CLI_ACCESS_DENIED', error: 'Forwarded CLI steering cannot queue input', retryable: false,
          } });
          expect(await client.getExecutionControl(chatId)).toEqual(before.control);
          expect(userContents((await client.getMessages(chatId)).messages)).toEqual([prompt]);
        };
        const terminals = () => client.eventsSince(cursor).flatMap(event =>
          (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === chatId
            ? [event.turnId] : [],
        );

        expect(proxy?.activeConnectionIds).toEqual([1, 2]);
        const primary = proxy!.capture(1);
        primary.hold(controllerToWorkerDirection(backend) === 'toTarget' ? 'fromTarget' : 'toTarget');
        try {
          held.release();
          await protocol.waitForTurnCompletion(7_000);
          expect(terminals()).toEqual([]);
          expect((await client.getChatSnapshot(chatId, 0)).processingPhase).toBe('running');
          await assertDenied('settling', steer);
        } finally {
          primary.restore();
        }

        expectFinished((await client.waitForTurnTerminal(chatId, started.turnId, { afterIndex: cursor })).type);
        await client.waitForProcessing(chatId, false, { afterIndex: cursor });
        await assertDenied('idle', {
          ...steer, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        });
        const strict = await invoke('executor', { ...steer, whenTurnUnavailable: 'reject' });
        expect(strict).toMatchObject({ status: 409, body: { errorCode: 'STEER_TURN_UNAVAILABLE' } });
        expect(await client.getExecutionControl(chatId)).toEqual(before.control);
        await client.ping();
        expect(terminals()).toEqual([started.turnId]);
        expect(model.requestsSince(requestCursor)).toHaveLength(1);
        model.assertSettled();

        const positiveChatId = fixture.newChatId();
        const positivePrompt = marker('QUEUE_POSITIVE_PROMPT');
        const sentinel = marker('QUEUE_SENTINEL');
        const positiveRequestCursor = model.markRequests();
        const positiveHeld = model.scriptHeldTurn([codexAssistantMessage(marker('QUEUE_POSITIVE_REPLY'))]);
        let positiveTurnId: string;
        let pauseId: string;
        let sentinelId: string;
        let positiveCursor: number;
        try {
          const positive = await client.startChat(liveCodexStartRequest({
            chatId: positiveChatId, projectPath: executionDirs.project, command: positivePrompt,
            permissionMode: 'bypassPermissions',
          }));
          if (!positive.turnId) throw new Error('Positive control did not return a turn identity.');
          positiveTurnId = positive.turnId;
          await withTimeout(positiveHeld.requested, LIVE_TURN_TIMEOUT_MS,
            () => 'Codex did not enter the positive-control turn');
          const queued = await client.enqueueNew(positiveChatId, sentinel);
          sentinelId = queued.entryId;
          const { control } = await client.pauseQueue(positiveChatId);
          const pause = control.queue.pause;
          if (pause?.kind !== 'manual' || !pause.id) throw new Error('Expected a manual pause on the queued sentinel.');
          pauseId = pause.id;
          positiveCursor = client.markEvents();
        } finally {
          positiveHeld.release();
        }

        const positiveWait = { afterIndex: positiveCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS };
        expectFinished((await client.waitForTurnTerminal(positiveChatId, positiveTurnId, positiveWait)).type);
        await client.waitForProcessing(positiveChatId, false, positiveWait);
        const paused = await client.getExecutionControl(positiveChatId);
        expect(paused.queue.pause).toMatchObject({ kind: 'manual', id: pauseId });
        const sentinelEntry = { id: sentinelId, kind: 'turn', content: sentinel };
        expect(paused.queue.entries).toMatchObject([sentinelEntry]);

        const { transcriptViewId } = await client.getMessages(positiveChatId, { limit: 1 });
        const controllerSteer: SteerCommandRequest = {
          chatId: positiveChatId, transcriptViewId, whenTurnUnavailable: 'queue',
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          content: marker('CONTROLLER_QUEUED_STEER'),
        };
        expect(await invoke('controller', controllerSteer)).toMatchObject({
          status: 202, body: { chatId: positiveChatId, delivery: 'queued' },
        });
        const browserSteer = {
          ...controllerSteer, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          content: marker('BROWSER_QUEUED_STEER'),
        };
        expect(await client.steer(browserSteer)).toMatchObject({ chatId: positiveChatId, delivery: 'queued' });
        expect((await client.getExecutionControl(positiveChatId)).queue).toMatchObject({
          pause: { kind: 'manual', id: pauseId },
          entries: [
            { kind: 'steer', content: controllerSteer.content },
            { kind: 'steer', content: browserSteer.content },
            sentinelEntry,
          ],
          recentlyDispatched: [],
        });
        expect(userContents((await client.getMessages(positiveChatId)).messages)).toEqual([positivePrompt]);
        expect(model.requestsSince(positiveRequestCursor)).toHaveLength(1);
        model.assertSettled();
      }, {
        serverEnvironment,
        async prepareWorkspace(directories) {
          await prepareWorkspace(directories);
          await protocol.prepareWorkspace(directories);
        },
        async interceptExecutorConnection(url) {
          proxy = await tcpLinkProxy(url);
          return proxy.url;
        },
      });
    } finally {
      held.release();
      model.reset();
      await proxy?.close();
    }
  }, 120_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLI_CODEX_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
