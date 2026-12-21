import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import {
  assistantContents,
  userContents,
} from '../../support/chat-assertions.js';
import { GarconApiError } from '../../support/garcon-client.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import {
  withIntegrationFixture,
  type IntegrationFixture,
} from '../../support/integration-fixture.js';
import { allSacsScriptedDriverFactories, sacsScriptedDriverFactories } from './drivers.js';
import type { SacsDriverEnvironment } from './driver.js';
import { ANTIGRAVITY_BINARY } from '../../support/scripted-antigravity.js';

const SACS_TIMEOUT_MS = 120_000;

const EXPECTED_FORKING_DRIVER_IDS = [
  'claude',
  'codex',
  ...(process.platform === 'linux' ? ['opencode'] : []),
  ...(ANTIGRAVITY_BINARY ? ['antigravity'] : []),
];
const EXPECTED_POINT_FORKING_DRIVER_IDS = [
  'claude',
  ...(process.platform === 'linux' ? ['opencode'] : []),
  ...(ANTIGRAVITY_BINARY ? ['antigravity'] : []),
];

test('[TLV5-FORK.01-SACS-CAPABILITY-01] registers the native forking facet for every native-fork provider', () => {
  expect(allSacsScriptedDriverFactories
    .filter((driver) => driver.forking !== null)
    .map((driver) => driver.id)
    .toSorted())
    .toEqual([...EXPECTED_FORKING_DRIVER_IDS].toSorted());
  expect(allSacsScriptedDriverFactories
    .filter((driver) => driver.forking?.pointForks)
    .map((driver) => driver.id)
    .toSorted())
    .toEqual([...EXPECTED_POINT_FORKING_DRIVER_IDS].toSorted());
});

for (const driverFactory of sacsScriptedDriverFactories) {
  if (!driverFactory.forking?.pointForks) continue;
  const forking = driverFactory.forking;

  describe(`SACS native forking: ${driverFactory.label}`, () => {
    let driver: SacsDriverEnvironment | undefined;

    beforeAll(async () => {
      driver = await driverFactory.start();
    });

    afterAll(async () => {
      await driver?.dispose();
    });

    test('[TLV5-FORK.03-SACS-POINT-01] forks natively at a message point, seeds the prefix, and resumes independently', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-fork-point`, async (fixture) => {
        try {
          const source = await twoTurnChat(fixture, activeDriver, 'POINT');
          const transcript = await fixture.client.getMessages(source.chatId);
          const anchor = transcript.messages.find((entry) => (
            entry.message.type === 'assistant-message'
            && entry.message.content.includes(source.firstReply)
          ));
          if (!anchor) throw new Error('Source transcript is missing the first reply row.');

          const forkChatId = fixture.newChatId();
          await forkChatOnceSettled(fixture, {
            sourceChatId: source.chatId,
            chatId: forkChatId,
            upToOrdinal: anchor.ordinal,
            transcriptViewId: transcript.transcriptViewId,
          });

          const forked = await fixture.client.getMessages(forkChatId);
          expect(userContents(forked.messages)).toEqual([source.firstPrompt]);
          expect(assistantContents(forked.messages)).toEqual([source.firstReply]);
          const forkedBinding = await readRegistryAgentSessionId(fixture, forkChatId);
          const sourceBinding = await readRegistryAgentSessionId(fixture, source.chatId);
          expect(forkedBinding).not.toBeNull();
          expect(forkedBinding).not.toBe(sourceBinding);

          const continuationPrompt = marker(activeDriver.id, 'POINT_CONTINUATION');
          const continuationReply = marker(activeDriver.id, 'POINT_CONTINUATION_REPLY');
          activeDriver.scriptAssistant(fixture, continuationReply);
          const continuation = await fixture.client.runChat(activeDriver.runRequest(fixture, {
            chatId: forkChatId,
            command: continuationPrompt,
          }));
          expect((await fixture.client.waitForTurnTerminal(forkChatId, continuation.turnId)).type)
            .toBe('agent-run-finished');
          expect(assistantContents((await fixture.client.getMessages(forkChatId)).messages))
            .toEqual([source.firstReply, continuationReply]);

          const sourceAfter = await fixture.client.getMessages(source.chatId);
          expect(userContents(sourceAfter.messages))
            .toEqual([source.firstPrompt, source.secondPrompt]);
          expect(assistantContents(sourceAfter.messages))
            .toEqual([source.firstReply, source.secondReply]);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);

    test('[WF-POINT-01] forks at the settled boundary before a later turn and sends only that prefix to the model', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-fork-boundary`, async (fixture) => {
        try {
          const source = await twoTurnChat(fixture, activeDriver, 'BOUNDARY');
          const transcript = await fixture.client.getMessages(source.chatId);
          const laterTurn = transcript.messages.find((entry) => (
            entry.message.type === 'user-message'
            && entry.message.content.includes(source.secondPrompt)
          ));
          if (!laterTurn) throw new Error('Source transcript is missing the later user turn.');

          const forkChatId = fixture.newChatId();
          await forkChatOnceSettled(fixture, {
            sourceChatId: source.chatId,
            chatId: forkChatId,
            upToOrdinal: laterTurn.ordinal - 1,
            transcriptViewId: transcript.transcriptViewId,
          });
          expect(await readRegistryAgentSessionId(fixture, forkChatId)).not.toBeNull();

          const prompt = marker(activeDriver.id, 'BOUNDARY_CONTINUATION');
          const reply = marker(activeDriver.id, 'BOUNDARY_CONTINUATION_REPLY');
          const cursor = activeDriver.markRequests(fixture);
          activeDriver.scriptAssistant(fixture, reply);
          const turn = await fixture.client.runChat(activeDriver.runRequest(fixture, {
            chatId: forkChatId,
            command: prompt,
          }));
          expect((await fixture.client.waitForTurnTerminal(forkChatId, turn.turnId)).type)
            .toBe('agent-run-finished');
          const requests = activeDriver.requestsSince(fixture, cursor);
          expect(requests).toHaveLength(1);
          const body = JSON.stringify(requests[0]!.body);
          for (const included of [source.firstPrompt, source.firstReply, prompt]) {
            expect(body).toContain(included);
          }
          expect(body).not.toContain(source.secondPrompt);
          expect(body).not.toContain(source.secondReply);
          expect(assistantContents((await fixture.client.getMessages(forkChatId)).messages))
            .toEqual([source.firstReply, reply]);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);

    test('[TLV5-FORK.01-SACS-NOTSETTLED-01] refuses an unsettled fork point until handoff consent', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-fork-refusal`, async (fixture) => {
        try {
          const source = await twoTurnChat(fixture, activeDriver, 'REFUSAL');
          const transcript = await fixture.client.getMessages(source.chatId);
          const anchor = [...transcript.messages].reverse().find((entry) => (
            entry.message.type === 'assistant-message'
            && entry.message.content.includes(source.secondReply)
          ));
          if (!anchor) throw new Error('Source transcript is missing the second reply row.');

          await forking.unsettle(fixture, source.chatId, source.secondReply);

          const forkChatId = fixture.newChatId();
          const refusal = await fixture.client.forkChat({
            sourceChatId: source.chatId,
            chatId: forkChatId,
            upToOrdinal: anchor.ordinal,
            transcriptViewId: transcript.transcriptViewId,
          }).then(() => null, (error: unknown) => error);
          expect(refusal).toBeInstanceOf(GarconApiError);
          expect(refusal).toMatchObject({
            status: 409,
            body: {
              errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED',
              retryable: true,
            },
          });

          const consented = await fixture.client.forkChat({
            sourceChatId: source.chatId,
            chatId: forkChatId,
            upToOrdinal: anchor.ordinal,
            transcriptViewId: transcript.transcriptViewId,
            allowHandoffFork: true,
          });
          expect(consented.chat.id).toBe(forkChatId);

          const forked = await fixture.client.getMessages(forkChatId);
          expect(userContents(forked.messages))
            .toEqual([source.firstPrompt, source.secondPrompt]);
          expect(assistantContents(forked.messages))
            .toEqual([source.firstReply, source.secondReply]);
          expect(await readRegistryAgentSessionId(fixture, forkChatId)).toBeNull();
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);
  });
}

for (const factory of sacsScriptedDriverFactories) {
  if (!factory.nativeSessions || factory.forking) continue;
  test(`handoff point fork carries only the selected prefix into a fresh session (${factory.label})`, async () => {
    const driver = await factory.start();
    try {
      await withIntegrationFixture(`${driver.id}-sacs-handoff-point`, async (fixture) => {
        const source = await twoTurnChat(fixture, driver, 'HANDOFF');
        const sourceBinding = await waitForPersistedNativeSession({
          directories: fixture.dirs, agentId: driver.id, chatId: source.chatId,
        });
        const transcript = await fixture.client.getMessages(source.chatId);
        const anchor = transcript.messages.find((entry) => entry.message.type === 'assistant-message');
        if (!anchor) throw new Error('Source transcript has no assistant row.');

        const chatId = fixture.newChatId();
        const forked = await fixture.client.forkChat({
          sourceChatId: source.chatId, chatId, transcriptViewId: transcript.transcriptViewId, upToOrdinal: anchor.ordinal,
        });
        expect(forked.chat.executorId ?? 'local').toBe(fixture.client.executorId);
        expect(await readRegistryAgentSessionId(fixture, chatId)).toBeNull();
        const fork = await fixture.client.getMessages(chatId);
        expect(userContents(fork.messages)).toEqual([source.firstPrompt]);
        expect(assistantContents(fork.messages)).toEqual([source.firstReply]);

        const prompt = marker(driver.id, 'FORK_INPUT');
        const reply = marker(driver.id, 'FORK_REPLY');
        const cursor = driver.markRequests(fixture);
        driver.scriptAssistant(fixture, reply);
        const turn = await fixture.client.runChat(driver.runRequest(fixture, { chatId, command: prompt }));
        expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
        const requests = driver.requestsSince(fixture, cursor);
        expect(requests).toHaveLength(1);
        const request = requests[0]!;
        const context = request.userTexts.join('\n');
        const markers = [source.firstPrompt, source.firstReply, prompt];
        const observed = Array.from(context.matchAll(new RegExp(markers.join('|'), 'g')), (match) => match[0]);
        expect(observed).toEqual(markers);
        const body = JSON.stringify(request.body);
        expect(body).not.toContain(source.secondPrompt);
        expect(body).not.toContain(source.secondReply);
        const binding = await waitForPersistedNativeSession({ directories: fixture.dirs, agentId: driver.id, chatId });
        expect(binding.agentSessionId).not.toBe(sourceBinding.agentSessionId);
        expect(assistantContents((await fixture.client.getMessages(chatId)).messages))
          .toEqual([source.firstReply, reply]);
        expect(assistantContents((await fixture.client.getMessages(source.chatId)).messages))
          .toEqual([source.firstReply, source.secondReply]);
        driver.assertSettled(fixture);
      }, driver.fixtureOptions);
    } finally {
      await driver.dispose();
    }
  }, SACS_TIMEOUT_MS);
}

interface TwoTurnChat {
  readonly chatId: string;
  readonly firstPrompt: string;
  readonly firstReply: string;
  readonly secondPrompt: string;
  readonly secondReply: string;
}

async function twoTurnChat(
  fixture: IntegrationFixture,
  driver: SacsDriverEnvironment,
  label: string,
): Promise<TwoTurnChat> {
  const firstPrompt = marker(driver.id, `${label}_FIRST_PROMPT`);
  const firstReply = marker(driver.id, `${label}_FIRST_REPLY`);
  const secondPrompt = marker(driver.id, `${label}_SECOND_PROMPT`);
  const secondReply = marker(driver.id, `${label}_SECOND_REPLY`);
  driver.scriptAssistant(fixture, firstReply);
  driver.scriptAssistant(fixture, secondReply);
  const chatId = fixture.newChatId();
  const first = await fixture.client.startChat(driver.startRequest(fixture, {
    chatId,
    projectPath: fixture.dirs.project,
    command: firstPrompt,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, first.turnId)).type)
    .toBe('agent-run-finished');
  const second = await fixture.client.runChat(driver.runRequest(fixture, {
    chatId,
    command: secondPrompt,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, second.turnId)).type)
    .toBe('agent-run-finished');
  return { chatId, firstPrompt, firstReply, secondPrompt, secondReply };
}

async function forkChatOnceSettled(
  fixture: IntegrationFixture,
  request: Parameters<IntegrationFixture['client']['forkChat']>[0],
): Promise<void> {
  const deadline = Date.now() + 30_000;
  for (;;) {
    try {
      await fixture.client.forkChat(request);
      return;
    } catch (error) {
      const unsettled = error instanceof GarconApiError
        && error.status === 409
        && (error.body as { errorCode?: string }).errorCode === 'TRANSCRIPT_NOT_YET_PERSISTED';
      if (!unsettled || Date.now() >= deadline) throw error;
    }
    await Bun.sleep(250);
  }
}

async function readRegistryAgentSessionId(
  fixture: IntegrationFixture,
  chatId: string,
): Promise<string | null> {
  const registryPath = join(fixture.dirs.workspace, 'chats.json');
  const registry = JSON.parse(await readFile(registryPath, 'utf8')) as {
    sessions?: Record<string, { agentSessionId?: unknown }>;
  };
  const chat = registry.sessions?.[chatId];
  if (!chat) throw new Error(`SACS chat ${chatId} is missing from the registry.`);
  return typeof chat.agentSessionId === 'string' && chat.agentSessionId
    ? chat.agentSessionId
    : null;
}

function requireDriver(
  driver: SacsDriverEnvironment | undefined,
  label: string,
): SacsDriverEnvironment {
  if (!driver) throw new Error(`${label} SACS driver was not initialized.`);
  return driver;
}

function marker(agentId: string, label: string): string {
  return `SACS_${agentId.toUpperCase()}_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}
