import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatExecutionControlUpdatedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import { antigravityLedgerProbeOptions, antigravityObservation, watchAntigravityLedger } from '../../support/antigravity-ledger-probe.js';
import { antigravityPermissionRaceEnvironment, antigravitySteerProbeEnvironment, waitForSteerProbeMarker, writeAntigravitySteerProbe } from '../../support/antigravity-steer-probe.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { geminiFunctionCall, geminiText } from '../../support/fake-gemini-model.js';
import { forkAtMessageWhenPersisted } from '../../support/fork-test-support.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { expectFinished, LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  ANTIGRAVITY_BINARY,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  waitForScriptedFixtureSettings,
  type ScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

describe.skipIf(!ANTIGRAVITY_BINARY)('scripted Antigravity steering', () => {
  let environment: ScriptedAntigravityTestEnvironment | undefined;

  beforeAll(() => {
    environment = startScriptedAntigravityTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  test('delivers concurrent steers in committed ledger order within the running turn', async () => {
    if (!environment) throw new Error('Scripted Antigravity environment was not initialized.');
    const { model } = environment;
    const firstPrompt = 'Synthetic batch prompt.';
    const firstSteer = crypto.randomUUID();
    const secondSteer = crypto.randomUUID();
    const steeredReply = 'Synthetic steered reply.';
    const requestCursor = model.markRequests();
    const held = model.scriptHeldTurn([geminiText('Synthetic first reply.')]);
    model.scriptTurn([geminiText(steeredReply)]);

    await withIntegrationFixture('antigravity-scripted-steer-batch', async (fixture) => {
      const chatId = fixture.newChatId();
      const eventCursor = fixture.client.markEvents();
      await waitForScriptedFixtureSettings(fixture.client);
      const first = await startAndObserveStartupPreferences(fixture.client, scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: firstPrompt,
      }));
      await held.requested;

      const requestsToSteer = [firstSteer, secondSteer].map((content) => ({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content,
      }));
      const results = await Promise.all(requestsToSteer.map(request => fixture.client.steer(request)));
      held.release();
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
        afterIndex: eventCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      expect(results).toMatchObject([
        { status: 'accepted', turnId: first.turnId, steerAcknowledgement: 'submitted' },
        { status: 'accepted', turnId: first.turnId, steerAcknowledgement: 'submitted' },
      ]);
      expect(await fixture.client.steer(requestsToSteer[0]!)).toMatchObject({
        status: 'duplicate', turnId: first.turnId, steerAcknowledgement: 'submitted',
      });
      const transcript = (await fixture.client.getMessages(chatId)).messages;
      const users = userContents(transcript);
      expect(users).toHaveLength(3);
      expect(users[0]).toBe(firstPrompt);
      const [, earlierSteer = '', laterSteer = ''] = users;
      expect(new Set([earlierSteer, laterSteer])).toEqual(new Set([firstSteer, secondSteer]));
      const requests = model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      const steeredText = requests[1]?.userTexts.join('\n') ?? '';
      for (const steer of [earlierSteer, laterSteer]) expect(steeredText.split(steer)).toHaveLength(2);
      expect(steeredText.indexOf(laterSteer)).toBeGreaterThan(steeredText.indexOf(earlierSteer));
      expect(assistantContents(transcript).at(-1)).toContain(steeredReply);
      model.assertSettled();
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
    }).finally(() => {
      held.release();
      model.reset();
    });
  }, 120_000);

  test.each(['plain', 'json'])('reports an unconfirmed steer through resume-async (%s)', async (format) => {
    if (!environment) throw new Error('Scripted Antigravity environment was not initialized.');
    const { model, serverEnvironment, prepareWorkspace } = environment;
    const guidance = marker('CLI_STEER');
    const held = model.scriptHeldTurn([geminiText('Original answer.')]);
    model.scriptTurn([geminiText('Steered answer.')]);

    await withCliFixture('antigravity-cli-steer', async (fixture) => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const afterIndex = client.markEvents();
      await waitForScriptedFixtureSettings(client);
      const { turnId } = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
        chatId, projectPath: executionDirs.project, command: 'Answer first.',
      }));
      await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not start the first request');
      const args = ['resume-async', chatId, '--allow-steer'];
      if (format === 'json') args.push('--json');
      const result = await runCli(fixture, [...args, guidance]);
      held.release();
      expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
      if (format === 'json') {
        expect(JSON.parse(result.stdout)).toMatchObject({
          command: 'resume-async', delivery: 'steer', steerAcknowledgement: 'submitted',
          receipt: { chatId, turnId, status: 'accepted' },
        });
      } else {
        expect(result.stdout).toBe(`chat id: ${chatId}\ndelivery: steer\nturn id: ${turnId}\nsteering submitted, agent receipt unconfirmed\n`);
      }
      expectFinished((await client.waitForTurnTerminal(chatId, turnId, {
        afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      expect(userContents((await client.getMessages(chatId)).messages)).toEqual(['Answer first.', guidance]);
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace }).finally(() => {
      held.release();
      model.reset();
    });
  }, 120_000);

  test.each(['original success', 'before timeout', 'success without usage', 'original error', 'steer error'])('attributes a delayed steer: %s', async (outcome) => {
    if (!environment) throw new Error('Scripted Antigravity environment was not initialized.');
    const { model, prepareWorkspace, serverEnvironment } = environment;
    const steer = marker('DELAYED_STEER');
    const reply = marker('DELAYED_REPLY');
    const requestCursor = model.markRequests();
    const fault = { kind: 'http-error', status: 400, message: 'Model request was rejected.', reason: 'INVALID_ARGUMENT' } as const;
    const held = model.scriptHeldTurn(outcome === 'original error' ? fault : [geminiText('Original answer.')], {
      omitUsage: outcome === 'success without usage',
    });
    model.scriptTurn(outcome === 'steer error' ? fault : [geminiText(reply)]);

    await withIntegrationFixture('antigravity-scripted-steer-delayed', async (fixture) => {
      const { client, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      await waitForScriptedFixtureSettings(client);
      const started = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
        chatId, projectPath: executionDirs.project, command: 'Answer first.',
      }));
      await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not start the first request');
      const result = client.steer({
        chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), content: steer,
      }).then(ack => ({ ack }), error => ({ error }));
      const release = () => writeFile(join(executionDirs.home, 'release-steer'), '');
      try {
        await waitForSteerProbeMarker(executionDirs.home, 'steer-written', LIVE_TURN_TIMEOUT_MS);
        held.release();
        if (outcome === 'steer error' || outcome === 'before timeout') {
          await waitForSteerProbeMarker(executionDirs.home, 'agy-original-reply', LIVE_TURN_TIMEOUT_MS);
          await release();
        }
        if (outcome === 'success without usage' || outcome === 'before timeout') {
          const steerAcknowledgement = outcome === 'before timeout' ? 'confirmed' : 'submitted';
          expect(await result).toMatchObject({ ack: { status: 'accepted', steerAcknowledgement } });
        } else {
          expect(await result).toMatchObject({ error: { body: { errorCode: 'STEER_OUTCOME_UNKNOWN' } } });
        }
      } finally {
        await release();
      }
      const terminal = await client.waitForTurnTerminal(chatId, started.turnId, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      const { messages: transcript, transcriptViewId } = await client.getMessages(chatId);
      if (outcome === 'original error' || outcome === 'steer error') {
        expect(terminal.type).toBe('agent-run-failed');
        const output = transcript.flatMap(({ message }) => message.type === 'assistant-message' || message.type === 'error'
          ? [[message.type, message.content]] : []);
        const errorRow = ['error', expect.stringContaining(fault.message)];
        expect(output).toEqual(outcome === 'original error'
          ? [errorRow, ['assistant-message', reply]]
          : [['assistant-message', 'Original answer.'], errorRow]);
      } else {
        expectFinished(terminal.type);
        const answers = assistantContents(transcript);
        if (outcome === 'before timeout') {
          const childId = fixture.newChatId();
          await forkAtMessageWhenPersisted(fixture, chatId, childId, transcript.at(-1)!.ordinal);
          const child = await client.getMessages(childId);
          expect(userContents(child.messages)).toEqual(['Answer first.', steer]);
          expect(assistantContents(child.messages)).toEqual(['Original answer.', reply]);
        } else if (outcome === 'original success') {
          expect(answers).toEqual(['Original answer.', reply]);
          const original = transcript.find(entry => entry.message.type === 'assistant-message')!;
          const point = {
            sourceChatId: chatId,
            chatId: fixture.newChatId(),
            transcriptViewId,
            upToOrdinal: original.ordinal,
          };
          expect(await rejectionOf(client.forkChat(point))).toMatchObject({
            status: 409,
            body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED' },
          });
          await client.forkChat({ ...point, allowHandoffFork: true });
          const child = await client.getMessages(point.chatId);
          expect(userContents(child.messages)).toEqual(['Answer first.', steer]);
          expect(assistantContents(child.messages)).toEqual(['Original answer.']);
        } else {
          expect(answers.join('')).toBe('Original answer.' + reply);
        }
      }
      expect(userContents(transcript)).toEqual(['Answer first.', steer]);
      const requests = model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.lastUserText).toContain(steer);
      model.assertSettled();
    }, {
      serverEnvironment: { ...serverEnvironment, ...antigravitySteerProbeEnvironment(ANTIGRAVITY_BINARY, steer) },
      resolveServerEnvironment: (dirs) => ({ GARCON_ANTIGRAVITY_BINARY: join(dirs.home, 'hold-steer') }),
      async prepareWorkspace(dirs) {
        await prepareWorkspace(dirs);
        await writeAntigravitySteerProbe(dirs.home);
      },
    }).finally(() => { held.release(); model.reset(); });
  }, 120_000);

  test('requires handoff to keep a committed steer refused during a permission race', async () => {
    if (!environment) throw new Error('Scripted Antigravity environment was not initialized.');
    const { model, serverEnvironment, prepareWorkspace } = environment;
    const toolCallId = 'permission-race';
    const prompt = marker('PROMPT');
    const steer = marker('REFUSED');
    const reply = marker('ANSWER');
    model.scriptTurn([geminiFunctionCall(toolCallId, 'run_command', {
      CommandLine: 'touch synthetic-marker', toolSummary: 'Create a marker', WaitMsBeforeAsync: 1000,
    })]);
    model.scriptTurn([geminiText(reply)]);
    await withIntegrationFixture('antigravity-scripted-steer-refusal', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const since = { afterIndex: client.markEvents(), timeoutMs: 20_000 };
      await waitForScriptedFixtureSettings(client);
      const started = await startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: prompt,
      }));
      await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'bash-tool-use'),
        'pending command', since,
      );
      expect(await rejectionOf(client.steer({
        chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), content: steer,
      }))).toMatchObject({ status: 409 });
      const permission = await client.waitForTransientPermission(chatId, undefined, since);
      if (permission.message.type !== 'permission-request') throw new Error('Expected a permission request.');
      await client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(), chatId,
        permissionOccurrenceId: permission.message.permissionOccurrenceId, allow: true, alwaysAllow: false,
      });
      expectFinished((await client.waitForTurnTerminal(chatId, started.turnId, since)).type);
      const { messages, transcriptViewId } = await client.getMessages(chatId);
      expect(userContents(messages)).toEqual([prompt, steer]);
      const point = { sourceChatId: chatId, chatId: fixture.newChatId(), transcriptViewId, upToOrdinal: messages.at(-1)!.ordinal };
      expect(await rejectionOf(client.forkChat(point))).toMatchObject({
        status: 409, body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED' },
      });
      await client.forkChat({ ...point, allowHandoffFork: true });
      const child = await client.getMessages(point.chatId);
      expect(userContents(child.messages)).toEqual([prompt, steer]);
      expect(assistantContents(child.messages)).toEqual([reply]);
      model.assertSettled();
    }, {
      serverEnvironment: { ...serverEnvironment, ...antigravityPermissionRaceEnvironment(ANTIGRAVITY_BINARY, toolCallId) },
      resolveServerEnvironment: (dirs) => ({ GARCON_ANTIGRAVITY_BINARY: join(dirs.home, 'hold-steer') }),
      async prepareWorkspace(dirs) {
        await prepareWorkspace(dirs);
        await writeAntigravitySteerProbe(dirs.home);
      },
    }).finally(() => model.reset());
  }, 120_000);

  test('holds a steer while a command awaits approval and delivers it into the same turn', async () => {
    if (!environment) throw new Error('Scripted Antigravity environment was not initialized.');
    const { model } = environment;
    const prompt = marker('APPROVAL_PROMPT');
    const steer = marker('APPROVAL_STEER');
    const steeredReply = marker('APPROVAL_STEERED_REPLY');
    const command = 'while [ ! -f steer-delivered ]; do sleep 0.05; done; echo ran';
    const requestCursor = model.markRequests();
    const held = model.scriptHeldTurn([geminiFunctionCall('approval-command', 'run_command', {
      CommandLine: command,
      toolSummary: 'Wait for the steering barrier',
      WaitMsBeforeAsync: 10_000,
    })]);
    model.scriptTurn([geminiText(steeredReply)]);

    await withIntegrationFixture('antigravity-scripted-steer-approval', async (fixture) => {
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const cursor = fixture.client.markEvents();
      await waitForScriptedFixtureSettings(fixture.client);
      const started = await startAndObserveStartupPreferences(fixture.client, scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      held.release();
      const permission = await fixture.client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (permission.message.type !== 'permission-request') throw new Error('Expected a command permission request.');

      const queued = await fixture.client.steer({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content: steer,
        whenTurnUnavailable: 'queue',
      });
      const queueWhilePending = (await fixture.client.getExecutionControl(chatId)).queue.entries
        .map((entry) => [entry.content, entry.kind]);
      const usersWhilePending = userContents((await fixture.client.getMessages(chatId)).messages);
      const beforeApproval = fixture.client.markEvents();
      try {
        await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(),
          chatId,
          permissionOccurrenceId: permission.message.permissionOccurrenceId,
          allow: true,
          alwaysAllow: false,
        });
        await antigravityObservation(fixture, 'session/prompt', LIVE_TURN_TIMEOUT_MS, steer);
      } finally {
        await writeFile(join(fixture.executionDirs.project, 'steer-delivered'), '');
      }
      const consumed = await fixture.client.waitForEvent(
        (event): event is ChatExecutionControlUpdatedMessage => event.type === 'chat-execution-control-updated'
          && event.chatId === chatId && event.control.queue.entries.length === 0,
        'pending steer consumed', { afterIndex: beforeApproval, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, started.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);

      if (queued.delivery !== 'queued') throw new Error('Expected pending guidance.');
      expect(consumed.control.queue.recentlyDispatched).toMatchObject([
        { entryId: queued.entryId, steerOutcome: 'confirmed' },
      ]);
      expect(queueWhilePending).toEqual([[steer, 'steer']]);
      expect(usersWhilePending).toEqual([prompt]);
      const transcript = (await fixture.client.getMessages(chatId)).messages;
      expect(userContents(transcript)).toEqual([prompt, steer]);
      expect(assistantContents(transcript).at(-1)).toContain(steeredReply);
      const requests = model.requestsSince(requestCursor);
      expect(requests).toHaveLength(2);
      expect(requests[1]?.functionResponses.map((response) => response.id)).toEqual(['approval-command']);
      expect(requests[1]?.userTexts.join('\n')).toContain(steer);
      model.assertSettled();
    }, antigravityLedgerProbeOptions(environment)).finally(() => { held.release(); model.reset(); });
  }, 120_000);
});

function marker(label: string): string {
  return `SCRIPTED_ANTIGRAVITY_STEER_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
