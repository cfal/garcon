import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents, countUserContent, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import {
  fxProbeFixtureOptions,
  readFxPromptTerminals,
  waitForFxProbeMarker,
} from '../../support/fx-acp-probe.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  FX_BINARY,
  fxNativeSession,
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
  return `SCRIPTED_FX_STEER_${name}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function waitForRequestCount(
  environment: ScriptedFxTestEnvironment,
  count: number,
): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (environment.model.requests().length < count) {
    if (Date.now() >= deadline) throw new Error(`fx dispatched ${environment.model.requests().length} model requests; expected ${count}.`);
    await Bun.sleep(20);
  }
}

describe.skipIf(!FX_BINARY)('scripted fx steering', () => {
  beforeEach(() => {
    environment = startScriptedFxTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('confirms absorption once, suppresses the native echo, and deduplicates retries', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('PROMPT');
    const steer = marker('GUIDANCE');
    const firstReply = marker('FIRST_REPLY');
    const steeredReply = marker('STEERED_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn((request) => {
      expect(request.userTexts.at(-1)).toContain('<user_steering>');
      expect(request.userTexts.at(-1)).toContain(steer);
      return [chatCompletionsText(steeredReply)];
    });

    try {
      await withIntegrationFixture('fx-scripted-steer-absorbed', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: prompt,
        }));
        await held.requested;
        const request = {
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: steer,
        };
        const pending = fixture.client.steer(request);
        await waitForFxProbeMarker(fixture.executionDirs.home, 'steer-queued', LIVE_TURN_TIMEOUT_MS);
        held.release();
        await Promise.all([
          waitForFxProbeMarker(fixture.executionDirs.home, 'steer-echo', LIVE_TURN_TIMEOUT_MS),
          waitForFxProbeMarker(fixture.executionDirs.home, 'steer-absorbed', LIVE_TURN_TIMEOUT_MS),
        ]);

        expect(await pending).toMatchObject({ status: 'accepted', turnId: turn.turnId });
        expect(await fixture.client.steer(request)).toMatchObject({ status: 'duplicate', turnId: turn.turnId });
        expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');

        const transcript = (await fixture.client.getMessages(chatId)).messages;
        expect(userContents(transcript)).toEqual([prompt, steer]);
        expect(countUserContent(transcript, steer)).toBe(1);
        expect(assistantContents(transcript).join('\n')).toContain(firstReply);
        expect(assistantContents(transcript).join('\n')).toContain(steeredReply);
        expect(testEnvironment.model.requests()).toHaveLength(2);
        expect(testEnvironment.model.requests()[0]?.userTexts.join('\n')).not.toContain(steer);
        expect(testEnvironment.model.requests()[1]?.userTexts.join('\n').split(steer)).toHaveLength(2);
        testEnvironment.model.assertSettled();
      }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY, { queueProbe: true }));
    } finally {
      held.release();
    }
  }, TURN_TIMEOUT_MS);

  test('distinguishes a late ordinary native turn from mid-turn absorption', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('LATE_PROMPT');
    const steer = marker('LATE_GUIDANCE');
    const firstReply = marker('LATE_FIRST_REPLY');
    const lateReply = marker('LATE_ORDINARY_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn((request) => {
      expect(request.userTexts.at(-1)).toBe(steer);
      return [chatCompletionsText(lateReply)];
    });

    let probeHome: string | undefined;
    try {
      await withIntegrationFixture('fx-scripted-steer-late-ordinary', async (fixture) => {
        probeHome = fixture.executionDirs.home;
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: prompt,
        }));
        await held.requested;
        const pending = fixture.client.steer({
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: steer,
        });
        await waitForFxProbeMarker(fixture.executionDirs.home, 'steer-written', LIVE_TURN_TIMEOUT_MS);
        held.release();
        await waitForFxProbeMarker(fixture.executionDirs.home, 'original-reply', LIVE_TURN_TIMEOUT_MS);
        await writeFile(join(fixture.executionDirs.home, 'release-steer'), '');

        expect(await pending).toMatchObject({ status: 'accepted', turnId: turn.turnId });
        expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-finished');
        expect(await Bun.file(join(fixture.executionDirs.home, 'steer-echo')).exists()).toBe(false);
        expect(await Bun.file(join(fixture.executionDirs.home, 'steer-absorbed')).exists()).toBe(false);

        const transcript = (await fixture.client.getMessages(chatId)).messages;
        expect(userContents(transcript)).toEqual([prompt, steer]);
        expect(assistantContents(transcript).join('\n')).toContain(firstReply);
        expect(assistantContents(transcript).join('\n')).toContain(lateReply);
        expect(testEnvironment.model.requests()).toHaveLength(2);
        expect(testEnvironment.model.requests()[0]?.userTexts.join('\n')).not.toContain(steer);
        expect(testEnvironment.model.requests()[1]?.userTexts.filter(text => text === steer)).toHaveLength(1);
        testEnvironment.model.assertSettled();
      }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY, { lateSteer: true }));
    } finally {
      held.release();
      if (probeHome) await writeFile(join(probeHome, 'release-steer'), '').catch(() => undefined);
    }
  }, TURN_TIMEOUT_MS);

  test('reports unknown before Stop drops the steer and folds the interrupted inputs into an explicit successor', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('STOP_PROMPT');
    const steer = marker('DROPPED_GUIDANCE');
    const recovery = marker('RECOVERY_PROMPT');
    const recoveryReply = marker('RECOVERY_REPLY');
    const gate = Promise.withResolvers<void>();
    testEnvironment.model.scriptSplitTurn([], [chatCompletionsText(marker('CANCELLED_REPLY'))], gate.promise);
    const held = { requested: waitForRequestCount(testEnvironment, 1), release: gate.resolve };
    testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);

    try {
      await withIntegrationFixture('fx-scripted-steer-dropped', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: prompt,
        }));
        await held.requested;
        const session = await fxNativeSession(fixture, chatId);
        const rejected = rejectionOf(fixture.client.steer({
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: steer,
        }));
        await waitForFxProbeMarker(fixture.executionDirs.home, 'steer-queued', LIVE_TURN_TIMEOUT_MS);

        const stopCursor = fixture.client.markEvents();
        const [stop, rejection] = await Promise.all([
          fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }),
          rejected,
        ]);
        expect(stop.outcome).toBe('interrupt-requested');
        expect(rejection).toMatchObject({
          status: 500,
          body: { errorCode: 'STEER_OUTCOME_UNKNOWN', retryable: false },
        });
        await waitForFxProbeMarker(fixture.executionDirs.home, 'steer-dropped', LIVE_TURN_TIMEOUT_MS);
        const nativeTerminals = await readFxPromptTerminals(fixture.executionDirs.home);
        expect(nativeTerminals).toContainEqual(expect.objectContaining({
          stopReason: 'cancelled',
          meta: expect.objectContaining({
            fx: expect.objectContaining({ steering: 'dropped' }),
          }),
        }));
        await fixture.client.waitForProcessing(chatId, false, {
          afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        held.release();
        expect(testEnvironment.model.requests()).toHaveLength(1);

        const nextCursor = fixture.client.markEvents();
        const next = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: recovery }));
        await waitForVisibleResponse({
          fixture, chatId, turnId: next.turnId, marker: recoveryReply, afterIndex: nextCursor,
        });

        expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
        const transcript = (await fixture.client.getMessages(chatId)).messages;
        expect(countUserContent(transcript, prompt)).toBe(1);
        expect(countUserContent(transcript, steer)).toBe(1);
        expect(countUserContent(transcript, recovery)).toBe(1);
        const requests = testEnvironment.model.requests();
        expect(requests).toHaveLength(2);
        expect(requests[0]?.userTexts).toEqual([prompt]);
        expect(requests[1]?.userTexts.filter(text => text.includes(steer))).toEqual([
          [prompt, steer, recovery].join('\n\n'),
        ]);
        testEnvironment.model.assertSettled();
      }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY, { queueProbe: true }));
    } finally {
      held.release();
    }
  }, TURN_TIMEOUT_MS);

  test('returns unknown after child death follows a steer write and never retries it implicitly', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('DEATH_PROMPT');
    const steer = marker('LOST_GUIDANCE');
    const recovery = marker('AFTER_DEATH_PROMPT');
    const recoveryReply = marker('AFTER_DEATH_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(marker('LOST_REPLY'))]);
    testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);

    try {
      await withIntegrationFixture('fx-scripted-steer-death', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedFxStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: prompt,
        }));
        await held.requested;
        const session = await fxNativeSession(fixture, chatId);
        const rejected = rejectionOf(fixture.client.steer({
          clientRequestId: crypto.randomUUID(),
          clientMessageId: crypto.randomUUID(),
          chatId,
          content: steer,
        }));
        await waitForFxProbeMarker(fixture.executionDirs.home, 'steer-written', LIVE_TURN_TIMEOUT_MS);

        expect(await rejected).toMatchObject({
          status: 500,
          body: { errorCode: 'STEER_OUTCOME_UNKNOWN' },
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).type).toBe('agent-run-failed');
        held.release();
        expect(testEnvironment.model.requests()).toHaveLength(1);

        const nextCursor = fixture.client.markEvents();
        const next = await fixture.client.runChat(scriptedFxRunRequest({ chatId, command: recovery }));
        await waitForVisibleResponse({
          fixture, chatId, turnId: next.turnId, marker: recoveryReply, afterIndex: nextCursor,
        });

        expect((await fxNativeSession(fixture, chatId)).agentSessionId).toBe(session.agentSessionId);
        const transcript = (await fixture.client.getMessages(chatId)).messages;
        expect(countUserContent(transcript, prompt)).toBe(1);
        expect(countUserContent(transcript, steer)).toBe(1);
        expect(countUserContent(transcript, recovery)).toBe(1);
        expect(testEnvironment.model.requests()).toHaveLength(2);
        expect(testEnvironment.model.requests().every(request => !request.userTexts.includes(steer))).toBe(true);
        testEnvironment.model.assertSettled();
      }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY, { dieAfterSteer: true }));
    } finally {
      held.release();
    }
  }, TURN_TIMEOUT_MS);
});
