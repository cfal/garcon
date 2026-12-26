import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import type { AgentRunCommandRequest, StartChatCommandResponse, SteerAcknowledgement } from '../../../contract/chat-command-contracts.js';
import type { ChatMessagesMessage, ChatSessionStoppedMessage } from '../../../contract/ws-events.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { geminiText } from '../../support/fake-gemini-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import {
  type IntegrationDirectories,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  expectStoppedTurnEventOrder,
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveClaudeRunRequest,
  liveClaudeStartRequest,
} from '../../support/live-claude.js';
import {
  liveCodexRunRequest,
  liveCodexStartRequest,
} from '../../support/live-codex.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import {
  ANTIGRAVITY_BINARY,
  scriptedAntigravityRunRequest,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  waitForScriptedFixtureSettings,
} from '../../support/scripted-antigravity.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import {
  holdOpenCodeTurnAfterTool,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

interface HeldModelTurn {
  readonly requested: Promise<{
    readonly userTexts: readonly string[];
  }>;
  release(): void;
}

interface SteeringContractDriver {
  readonly id: string;
  readonly acknowledgement: SteerAcknowledgement;
  readonly serverEnvironment?: Record<string, string>;
  readonly resolveServerEnvironment?: (
    directories: IntegrationDirectories,
  ) => Record<string, string>;
  readonly prepareWorkspace?: (directories: IntegrationDirectories) => Promise<void>;
  readonly prepareRemoteController?: IntegrationFixtureOptions['prepareRemoteController'];
  readonly afterGarconStop?: (directories: IntegrationDirectories) => Promise<void>;
  readonly extraDiagnostics?: (
    directories: IntegrationDirectories,
  ) => Record<string, unknown>;
  readonly holdLateSteerReply?: (reply: string) => HeldModelTurn;
  readonly releaseHeldAfterNextRequest?: (held: HeldModelTurn) => Promise<void>;
  startChat(client: GarconTestClient, input: {
    chatId: string;
    projectPath: string;
    command: string;
  }): Promise<StartChatCommandResponse>;
  runRequest(input: { chatId: string; command: string }): Omit<AgentRunCommandRequest, 'transcriptViewId'>;
  holdReply(reply: string, fixture: IntegrationFixture, chatId: string): HeldModelTurn;
  scriptReply(reply: string): void;
  markRequests(): number;
  userTextsSince(cursor: number): readonly string[];
  assertSettled(): void;
  reset(): void;
}

interface SteeringContractEnvironment {
  readonly driver: SteeringContractDriver;
  dispose(): void | Promise<void>;
}

async function waitForCommittedAssistant(
  client: GarconTestClient, chatId: string, reply: string, afterIndex: number,
): Promise<void> {
  await client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === reply),
    'committed OpenCode assistant row',
    { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
}

function defineSteeringConformance(
  providerName: string,
  startEnvironment: () => Promise<SteeringContractEnvironment>,
): void {
  describe(`${providerName} scripted steering conformance`, () => {
    let environment: SteeringContractEnvironment | undefined;

    beforeAll(async () => {
      environment = await startEnvironment();
    });

    afterAll(async () => {
      await environment?.dispose();
    });

    test.each([0, 1])('uses queue position %i as same-turn steering input exactly once', async (sourceIndex) => {
      if (!environment) throw new Error(`${providerName} environment was not initialized.`);
      const { driver } = environment;
      const firstPrompt = marker(driver.id, 'QUEUE_FIRST_PROMPT');
      const steerPrompt = marker(driver.id, 'QUEUE_STEER_PROMPT');
      const futurePrompt = marker(driver.id, 'QUEUE_FUTURE_PROMPT');
      const firstReply = marker(driver.id, 'QUEUE_FIRST_REPLY');
      const steerReply = marker(driver.id, 'QUEUE_STEER_REPLY');
      const futureReply = marker(driver.id, 'QUEUE_FUTURE_REPLY');
      let held: HeldModelTurn | undefined;

      try {
        await withIntegrationFixture(`${driver.id}-scripted-queue-steering`, async (fixture) => {
          const chatId = fixture.newChatId();
          held = driver.holdReply(firstReply, fixture, chatId);
          driver.scriptReply(steerReply);
          driver.scriptReply(futureReply);
          const activeCursor = fixture.client.markEvents();
          const active = await driver.startChat(fixture.client, {
            chatId,
            projectPath: fixture.dirs.project,
            command: firstPrompt,
          });
          if (!active.turnId) throw new Error(`${providerName} omitted the active turn id.`);
          await held.requested;

          const queuedPrompts = sourceIndex === 0 ? [steerPrompt, futurePrompt] : [futurePrompt, steerPrompt];
          for (const content of queuedPrompts) await fixture.client.enqueueNew(chatId, content);
          const paused = await fixture.client.pauseQueue(chatId);
          expect(paused.control.queue.entries.map((entry) => entry.content)).toEqual(queuedPrompts);
          const source = paused.control.queue.entries[sourceIndex];
          if (!source) throw new Error(`${providerName} omitted the queued steer source.`);
          const request = {
            clientRequestId: crypto.randomUUID(),
            clientMessageId: crypto.randomUUID(),
            chatId,
            entryId: source.id,
            expectedRevision: source.revision,
            expectedReorderRevision: paused.control.queue.reorderRevision,
          };

          const steered = await fixture.client.steerQueued(request);
          const duplicate = await fixture.client.steerQueued(request);

          expect(steered).toMatchObject({ status: 'accepted', turnId: active.turnId, steerAcknowledgement: driver.acknowledgement });
          expect(duplicate).toMatchObject({ status: 'duplicate', turnId: active.turnId, steerAcknowledgement: driver.acknowledgement });
          expect(steered.control?.queue.entries.map((entry) => entry.content)).toEqual([futurePrompt]);
          expect(steered.control?.queue.pause).toEqual(paused.control.queue.pause);
          expect(steered.control?.queue.recentlyDispatched).toContainEqual(expect.objectContaining({
            entryId: source.id,
            revision: source.revision,
          }));

          held.release();
          expectFinished((await fixture.client.waitForTurnTerminal(chatId, active.turnId, {
            afterIndex: activeCursor,
            timeoutMs: LIVE_TURN_TIMEOUT_MS,
          })).type);

          const stillPaused = await fixture.client.getExecutionControl(chatId);
          expect(stillPaused.queue.entries.map((entry) => entry.content)).toEqual([futurePrompt]);
          expect(stillPaused.queue.pause).toEqual(paused.control.queue.pause);
          expect(userContents((await fixture.client.getMessages(chatId)).messages)).toEqual([
            firstPrompt,
            steerPrompt,
          ]);

          const futureCursor = fixture.client.markEvents();
          await fixture.client.resumeQueue(chatId, stillPaused.queue.pause!.id);
          const futureInput = await fixture.client.waitForCommittedUserInput(
            chatId,
            futurePrompt,
            { afterIndex: futureCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
          );
          const futureTerminal = await fixture.client.waitForTurnTerminal(
            chatId,
            undefined,
            {
              afterIndex: fixture.client.events().lastIndexOf(futureInput) + 1,
              timeoutMs: LIVE_TURN_TIMEOUT_MS,
            },
          );
          expect(futureTerminal.turnId).not.toBe(active.turnId);
          expectFinished(futureTerminal.type);

          const transcript = await fixture.client.getMessages(chatId);
          expect(userContents(transcript.messages)).toEqual([
            firstPrompt,
            steerPrompt,
            futurePrompt,
          ]);
          const assistants = assistantContents(transcript.messages);
          expect(assistants.some((content) => content.includes(steerReply))).toBe(true);
          expect(assistants.some((content) => content.includes(futureReply))).toBe(true);
          driver.assertSettled();
        }, {
          serverEnvironment: driver.serverEnvironment,
          resolveServerEnvironment: driver.resolveServerEnvironment,
          prepareWorkspace: driver.prepareWorkspace,
          prepareRemoteController: driver.prepareRemoteController,
          afterGarconStop: driver.afterGarconStop,
          extraDiagnostics: driver.extraDiagnostics,
        });
      } finally {
        held?.release();
        driver.reset();
      }
    }, 120_000);

    test('keeps accepted guidance durable across best-effort stop', async () => {
      if (!environment) throw new Error(`${providerName} environment was not initialized.`);
      const { driver } = environment;
      const firstPrompt = marker(driver.id, 'STOP_FIRST_PROMPT');
      const steerPrompt = marker(driver.id, 'STOP_STEER_PROMPT');
      const cancelledReply = marker(driver.id, 'STOP_CANCELLED_REPLY');
      const lateSteerReply = marker(driver.id, 'STOP_LATE_STEER_REPLY');
      const recoveryPrompt = marker(driver.id, 'STOP_RECOVERY_PROMPT');
      const recoveryReply = marker(driver.id, 'STOP_RECOVERY_REPLY');
      const requestCursor = driver.markRequests();
      let held: HeldModelTurn | undefined;
      let lateSteerHeld: HeldModelTurn | undefined;

      try {
        await withIntegrationFixture(`${driver.id}-scripted-steering-stop`, async (fixture) => {
          const chatId = fixture.newChatId();
          held = driver.holdReply(cancelledReply, fixture, chatId);
          lateSteerHeld = driver.holdLateSteerReply?.(lateSteerReply);
          const active = await driver.startChat(fixture.client, {
            chatId,
            projectPath: fixture.dirs.project,
            command: firstPrompt,
          });
          if (!active.turnId) throw new Error(`${providerName} omitted the active turn id.`);
          await held.requested;

          expect(await fixture.client.steer({
            clientRequestId: crypto.randomUUID(),
            clientMessageId: crypto.randomUUID(),
            chatId,
            content: steerPrompt,
          })).toMatchObject({ status: 'accepted', turnId: active.turnId, steerAcknowledgement: driver.acknowledgement });
          let deliverLateSteer: (() => Promise<void>) | undefined;
          if (lateSteerHeld) {
            const cancelledCursor = fixture.client.markEvents();
            held.release();
            const lateSteerRequest = await lateSteerHeld.requested;
            expect(lateSteerRequest.userTexts).toEqual([firstPrompt, steerPrompt]);
            if (driver.id === 'opencode') {
              await waitForCommittedAssistant(fixture.client, chatId, cancelledReply, cancelledCursor);
              const transport = OpenCodeTransportController.forFixture(fixture);
              const connection = await transport.activeGlobalConnectionId();
              await transport.holdGlobalStreamThroughMarkers(connection, lateSteerReply, lateSteerReply);
              lateSteerHeld.release();
              await transport.waitForEndMarkerBuffered(connection);
              deliverLateSteer = () => transport.releaseGlobalConnection(connection);
            }
          }

          const stopCursor = fixture.client.markEvents();
          expect(await fixture.client.stopChat({
            clientRequestId: crypto.randomUUID(),
            chatId,
          })).toMatchObject({ outcome: 'interrupt-requested' });
          await fixture.client.waitForProcessing(chatId, false, {
            afterIndex: stopCursor,
            timeoutMs: LIVE_TURN_TIMEOUT_MS,
          });
          if (lateSteerHeld) {
            await fixture.client.waitForEvent(
              (event): event is ChatSessionStoppedMessage =>
                event.type === 'chat-session-stopped'
                && event.chatId === chatId
                && event.intent === 'stop',
              `${providerName} stop confirmation`,
              { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
            );
          } else {
            await fixture.client.waitForTurnTerminal(chatId, active.turnId, {
              afterIndex: stopCursor,
              timeoutMs: LIVE_TURN_TIMEOUT_MS,
            });
            expectStoppedTurnEventOrder(
              fixture.client.eventsSince(stopCursor),
              chatId,
              active.turnId,
            );
          }

          if (deliverLateSteer) {
            await deliverLateSteer();
            await waitForCommittedAssistant(fixture.client, chatId, lateSteerReply, stopCursor);
          }
          const heldReleased = driver.releaseHeldAfterNextRequest
            ? withTimeout(
              driver.releaseHeldAfterNextRequest(held),
              LIVE_TURN_TIMEOUT_MS,
              () => `${providerName} held-reply barrier was not reached: the model never received the recovery request`,
            )
            : Promise.resolve(held.release());
          heldReleased.catch(() => {});
          lateSteerHeld?.release();
          driver.scriptReply(recoveryReply);
          const recoveryCursor = fixture.client.markEvents();
          const recovery = await fixture.client.runChat(driver.runRequest({
            chatId,
            command: recoveryPrompt,
          }));
          await heldReleased;
          await waitForVisibleResponse({
            fixture,
            chatId,
            turnId: recovery.turnId,
            marker: recoveryReply,
            afterIndex: recoveryCursor,
          });

          const sampledUserText = driver.userTextsSince(requestCursor).join('\n');
          expect(sampledUserText).toContain(steerPrompt);
          expect(sampledUserText).toContain(recoveryPrompt);
          const assistants = assistantContents((await fixture.client.getMessages(chatId)).messages);
          if (deliverLateSteer) expect(assistants).toEqual([cancelledReply, lateSteerReply, recoveryReply]);
          else expect(assistants.join('\n')).toContain(recoveryReply);
          driver.assertSettled();
        }, {
          serverEnvironment: driver.serverEnvironment,
          resolveServerEnvironment: driver.resolveServerEnvironment,
          prepareWorkspace: driver.prepareWorkspace,
          prepareRemoteController: driver.prepareRemoteController,
          afterGarconStop: driver.afterGarconStop,
          extraDiagnostics: driver.extraDiagnostics,
        });
      } finally {
        held?.release();
        lateSteerHeld?.release();
        driver.reset();
      }
    }, 120_000);
  });
}

defineSteeringConformance('Claude', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  return {
    driver: {
      id: 'claude',
      acknowledgement: 'submitted',
      serverEnvironment: environment.serverEnvironment,
      startChat: (client, input) => client.startChat(liveClaudeStartRequest(input)),
      runRequest: liveClaudeRunRequest,
      holdReply: (reply) => environment.model.scriptHeldTurn([claudeText(reply)]),
      scriptReply: (reply) => environment.model.scriptTurn([claudeText(reply)]),
      markRequests: () => environment.model.markRequests(),
      userTextsSince: (cursor) => environment.model.requestsSince(cursor)
        .flatMap((request) => request.userTexts),
      assertSettled: () => environment.model.assertSettled(),
      reset: () => environment.model.reset(),
    },
    dispose: () => environment.dispose(),
  };
});

defineSteeringConformance('Codex', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  return {
    driver: {
      id: 'codex',
      acknowledgement: 'confirmed',
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      startChat: (client, input) => startAndObserveStartupPreferences(client, liveCodexStartRequest(input)),
      runRequest: liveCodexRunRequest,
      holdReply: (reply) => environment.model.scriptHeldTurn([codexAssistantMessage(reply)]),
      scriptReply: (reply) => environment.model.scriptTurn([codexAssistantMessage(reply)]),
      markRequests: () => environment.model.markRequests(),
      userTextsSince: (cursor) => environment.model.requestsSince(cursor)
        .flatMap((request) => request.userTexts),
      assertSettled: () => environment.model.assertSettled(),
      reset: () => environment.model.reset(),
    },
    dispose: () => environment.dispose(),
  };
});

if (process.platform === 'linux') {
  defineSteeringConformance('OpenCode', async () => {
    const environment = startScriptedOpenCodeTestEnvironment({ proxy: true, captureTransport: true });
    return {
      driver: {
        ...environment,
        id: 'opencode',
        acknowledgement: 'confirmed',
        holdLateSteerReply: (reply) => environment.model.scriptHeldTurn([chatCompletionsText(reply)]),
        startChat: (client, input) => client.startChat(scriptedOpenCodeStartRequest(input)),
        runRequest: scriptedOpenCodeRunRequest,
        holdReply: (reply, fixture, chatId) => holdOpenCodeTurnAfterTool(fixture, environment.model, [chatCompletionsText(reply)], chatId),
        scriptReply: (reply) => environment.model.scriptTurn([chatCompletionsText(reply)]),
        markRequests: () => environment.model.markRequests(),
        userTextsSince: (cursor) => environment.model.requestsSince(cursor)
          .flatMap((request) => request.userTexts),
        assertSettled: () => environment.model.assertSettled(),
        reset: () => environment.model.reset(),
      },
      dispose: () => environment.dispose(),
    };
  });
}

if (ANTIGRAVITY_BINARY) {
  defineSteeringConformance('Antigravity', async () => {
    const environment = startScriptedAntigravityTestEnvironment();
    return {
      driver: {
        id: 'antigravity',
        acknowledgement: 'submitted',
        serverEnvironment: environment.serverEnvironment,
        prepareWorkspace: environment.prepareWorkspace,
        startChat: async (client, input) => {
          await waitForScriptedFixtureSettings(client);
          return startAndObserveStartupPreferences(client, scriptedAntigravityStartRequest(input));
        },
        runRequest: scriptedAntigravityRunRequest,
        holdReply: (reply) => environment.model.scriptHeldTurn([geminiText(reply)]),
        releaseHeldAfterNextRequest: async (held) => {
          await environment.model.releaseAfterNextRequest(held);
        },
        scriptReply: (reply) => environment.model.scriptTurn([geminiText(reply)]),
        markRequests: () => environment.model.markRequests(),
        userTextsSince: (cursor) => environment.model.requestsSince(cursor)
          .flatMap((request) => request.userTexts),
        assertSettled: () => environment.model.assertSettled(),
        reset: () => environment.model.reset(),
      },
      dispose: () => environment.dispose(),
    };
  });
}

function marker(provider: string, label: string): string {
  return `SCRIPTED_${provider.toUpperCase()}_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
