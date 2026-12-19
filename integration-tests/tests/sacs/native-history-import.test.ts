import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { ANTIGRAVITY_BINARY } from '../../support/scripted-antigravity.js';
import { FX_BINARY } from '../../support/scripted-fx.js';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseNativeSessionStatus } from '../../../contract/chat-command-contracts.js';
import type { ChatMessage } from '../../../contract/chat-types.js';
import { LedgerFixture, type LedgerRow } from '../../support/ledger-fixture.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import {
  GarconWsRequestError,
} from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  allSacsScriptedDriverFactories,
  sacsScriptedDriverFactories,
} from './drivers.js';
import type {
  SacsDriverEnvironment,
} from './driver.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const SACS_TIMEOUT_MS = 120_000;
const SOURCE_TIMESTAMP = '2026-08-16T00:00:00.000Z';

const DIRECT_DRIVER_IDS = [
  'direct-openai-responses-compatible',
  'direct-openai-compatible',
  'direct-anthropic-compatible',
] as const;

function isDirectDriver(id: string): boolean {
  return (DIRECT_DRIVER_IDS as readonly string[]).includes(id);
}
const DIRECT_NATIVE_FAILURE_CASES = [
  {
    failure: 'corrupt',
    caseId: '[TLV5-ADOPT.08-SACS-DIRECT-CORRUPT-01]',
  },
  {
    failure: 'missing',
    caseId: '[TLV5-ADOPT.08-SACS-DIRECT-MISSING-01]',
  },
] as const;

test('[TLV5-ADOPT.08-SACS-CAPABILITY-01] registers native import independently from session codecs', () => {
  expect(allSacsScriptedDriverFactories.map((driver) => [
    driver.id,
    driver.nativeHistoryImport !== null,
  ])).toEqual([
    ['claude', true],
    ['codex', true],
    ['direct-openai-responses-compatible', true],
    ['direct-openai-compatible', true],
    ['direct-anthropic-compatible', true],
    ...(process.platform === 'linux' ? [['opencode', true]] : []),
    ['pi', true],
    ...(ANTIGRAVITY_BINARY ? [['antigravity', true]] : []),
    ...(FX_BINARY ? [['fx', true]] : []),
  ]);
});

for (const driverFactory of sacsScriptedDriverFactories) {
  const nativeHistoryImport = driverFactory.nativeHistoryImport;
  if (!nativeHistoryImport || isDirectDriver(driverFactory.id)) continue;
  describe(`SACS native history: ${driverFactory.label}`, () => {
    let driver: SacsDriverEnvironment | undefined;

    beforeAll(async () => {
      driver = await driverFactory.start();
    });

    afterAll(async () => {
      await driver?.dispose();
    });

    if (driverFactory.id === 'antigravity' || driverFactory.id === 'pi') {
      test('recovers a missing native session in place and carries history into the next prompt', async () => {
        const activeDriver = requireDriver(driver, driverFactory.label);
        await withIntegrationFixture(`${activeDriver.id}-sacs-recovery`, async (fixture) => {
          try {
            const { chatId, contents } = await completedChat(fixture, activeDriver, 'RECOVERY');
            const source = await nativeHistoryImport.prepare(fixture, chatId);
            const persisted = () => waitForPersistedNativeSession({
              directories: fixture.dirs, chatId, agentId: activeDriver.id,
            });
            const status = () => nativeSessionStatus(fixture, chatId);
            const runTurn = async (label: string) => {
              const command = marker(activeDriver.id, `${label}_INPUT`);
              const reply = marker(activeDriver.id, `${label}_REPLY`);
              activeDriver.scriptAssistant(fixture, reply);
              const turn = await fixture.client.runChat(activeDriver.runRequest(fixture, { chatId, command }));
              expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId)).type)
                .toBe('agent-run-finished');
              return { command, reply };
            };

            const previous = await persisted();
            expect((await status()).availability).toBe('present');
            await source.remove();
            if (activeDriver.id === 'antigravity') {
              expect((await status()).availability).toBe('present');
              const { command, reply } = await runTurn('RETAINED');
              contents.push(command, reply);
            } else {
              expect((await status()).availability).toBe('missing');
            }

            const before = await fixture.client.getMessages(chatId);
            await fixture.restartGarcon();
            await fixture.client.getMessages(chatId, { purpose: 'activation' });
            const { availability, binding } = await status();
            expect(availability).toBe('missing');
            if (!binding) throw new Error('Expected the original session binding');

            const cursor = activeDriver.markRequests(fixture);
            await fixture.client.post('/api/v1/chats/fresh-session', {
              chatId, clientRequestId: crypto.randomUUID(), binding,
            });
            const recovered = await fixture.client.getMessages(chatId);
            expect(recovered.transcriptViewId).toBe(before.transcriptViewId);
            expect(conversationalContents(recovered.messages)).toEqual(contents);
            expect((await status()).binding).toBeNull();
            expect(activeDriver.requestsSince(fixture, cursor)).toHaveLength(0);

            const { command } = await runTurn('NEXT');
            const requests = activeDriver.requestsSince(fixture, cursor);
            expect(requests).toHaveLength(1);
            const prompt = requests[0]!.userTexts.join('\n');
            for (const text of [...contents, command]) expect(prompt).toContain(text);
            expect((await persisted()).agentSessionId).not.toBe(previous.agentSessionId);
            expect((await status()).availability).toBe('present');
            activeDriver.assertSettled(fixture);
          } finally {
            activeDriver.reset();
          }
        }, activeDriver.fixtureOptions);
      }, SACS_TIMEOUT_MS);
    }

    if (driverFactory.id === 'claude' || driverFactory.id === 'codex') {
      test('distinguishes a retained session from a cold missing transcript', async () => {
        const activeDriver = requireDriver(driver, driverFactory.label);
        await withIntegrationFixture(`${activeDriver.id}-sacs-session-status`, async (fixture) => {
          try {
            const { chatId } = await completedChat(fixture, activeDriver, 'SESSION_STATUS');
            const source = await nativeHistoryImport.prepare(fixture, chatId);
            const availability = async () => (await nativeSessionStatus(fixture, chatId)).availability;
            expect(await availability()).toBe('present');
            const page = await fixture.client.getMessages(chatId);
            const row = readRows(fixture, chatId, page.transcriptViewId).findLast((entry) => entry.kind === 'session');
            const path = row?.detail.nativeSession?.value.path;
            if (typeof path !== 'string') throw new Error('Expected a native transcript path');
            const original = await readFile(path);
            await source.remove();
            expect(await availability()).toBe('present');
            await fixture.restartGarcon({ beforeStart: () => source.remove() });
            await fixture.client.getMessages(chatId, { purpose: 'activation' });
            for (let attempt = 0; attempt < 3; attempt++) {
              expect(await availability()).toBe('missing');
            }
            await writeFile(path, original);
            expect(await availability()).toBe('present');
            activeDriver.assertSettled(fixture);
          } finally {
            activeDriver.reset();
          }
        }, activeDriver.fixtureOptions);
      }, SACS_TIMEOUT_MS);

      test('preserves native fork refusal and explicit handoff consent after cold source loss', async () => {
        const activeDriver = requireDriver(driver, driverFactory.label);
        await withIntegrationFixture(`${activeDriver.id}-sacs-lazy-fork-consent`, async (fixture) => {
          try {
            const planted = await completedChat(fixture, activeDriver, 'LAZY_FORK_CONSENT');
            const source = await nativeHistoryImport.prepare(fixture, planted.chatId);
            const before = await fixture.client.getMessages(planted.chatId);
            const binding = readRows(fixture, planted.chatId, before.transcriptViewId)
              .findLast((row) => row.kind === 'session')?.detail;
            const anchor = before.messages.findLast((row) => row.message.type === 'assistant-message');
            if (!anchor) throw new Error('Source transcript is missing its assistant row');
            await fixture.restartGarcon({ beforeStart: async () => {
              if (activeDriver.id === 'claude') {
                await source.remove();
              } else {
                const nativePath = binding?.nativeSession?.value.path;
                if (typeof nativePath !== 'string') throw new Error('Codex source has no native path');
                await writeFile(nativePath, '');
              }
            } });
            const request = {
              sourceChatId: planted.chatId,
              chatId: fixture.newChatId(),
              ...(activeDriver.id === 'claude'
                ? { upToOrdinal: anchor.ordinal, transcriptViewId: before.transcriptViewId }
                : {}),
            };
            expect(await rejectionOf(fixture.client.forkChat(request))).toMatchObject({
              status: 409,
              body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', retryable: true },
            });
            await fixture.client.forkChat({ ...request, allowHandoffFork: true });
            const child = await fixture.client.getMessages(request.chatId);
            expect(readRows(fixture, request.chatId, child.transcriptViewId).some((row) => row.kind === 'session'))
              .toBe(false);
            expect(conversationalContents(child.messages)).toEqual(planted.contents);
            expect(await fixture.client.getMessages(planted.chatId)).toEqual(before);
            activeDriver.assertSettled(fixture);
          } finally {
            activeDriver.reset();
          }
        }, activeDriver.fixtureOptions);
      }, SACS_TIMEOUT_MS);

      test('forks on first use from the ledger without startup native reconciliation', async () => {
        const activeDriver = requireDriver(driver, driverFactory.label);
        await withIntegrationFixture(`${activeDriver.id}-sacs-lazy-fork-ledger`, async (fixture) => {
          try {
            await fixture.client.updateSettings({ features: { transcriptSearch: { enabled: false } } });
            const planted = await completedChat(fixture, activeDriver, 'LAZY_FORK');
            await nativeHistoryImport.prepare(fixture, planted.chatId);
            const binding = await readRegistrySessionBinding(fixture, planted.chatId);
            await fixture.restartGarcon({ beforeStart: async () => {
              await rm(join(fixture.dirs.workspace, 'chat-metadata.json'), { force: true });
              const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
              try {
                const view = store.currentView(planted.chatId);
                const session = store.currentSession(planted.chatId)?.detail;
                if (!view || !session?.nativeSession) throw new Error('Source native binding missing');
                const nativeSession = {
                  ...session.nativeSession,
                  value: { ...session.nativeSession.value, path: join(fixture.dirs.root, 'missing-native-session.jsonl') },
                };
                store.append(planted.chatId, view.viewId, [{
                  kind: 'session', at: SOURCE_TIMESTAMP, detail: { ...session, nativeSession }, providerMeta: null,
                }]);
              } finally {
                store.close();
              }
              await updateRegistryChat(fixture, planted.chatId, (chat) => {
                chat.agentSessionId = null;
                chat.nativeSession = null;
                chat.nativeSeedReceipt = null;
              });
            } });
            expect(fixture.garcon.logs.join('\n')).not.toContain('native session reconciliation');
            const childId = fixture.newChatId();
            await fixture.client.forkChat({ sourceChatId: planted.chatId, chatId: childId });
            expect((await nativeSessionStatus(fixture, planted.chatId)).availability).toBe('present');
            const childBinding = await readRegistrySessionBinding(fixture, childId);
            expect(childBinding.agentSessionId).not.toBe(binding.agentSessionId);
            expect(childBinding.nativeSession).not.toBeNull();
            expect(conversationalContents((await fixture.client.getMessages(childId)).messages)).toEqual(planted.contents);
            activeDriver.assertSettled(fixture);
          } finally {
            activeDriver.reset();
          }
        }, activeDriver.fixtureOptions);
      }, SACS_TIMEOUT_MS);
    }

    test('[TLV5-ADOPT.08-SACS-NATIVE-MISSING-01] preserves the current view when the selected native source is missing', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-native-missing`, async (fixture) => {
        try {
          const planted = await completedChat(fixture, activeDriver, 'NATIVE_MISSING');
          const source = await nativeHistoryImport.prepare(fixture, planted.chatId);
          const before = await fixture.client.getMessages(planted.chatId);

          await source.remove();
          await expectReloadFailurePreserves(fixture, planted.chatId, before);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);

    test('[TLV5-ADOPT.08-SACS-NATIVE-READ-FAILURE-01] preserves the current view when the selected native source is unreadable', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-native-unreadable`, async (fixture) => {
        try {
          const planted = await completedChat(fixture, activeDriver, 'NATIVE_UNREADABLE');
          const source = await nativeHistoryImport.prepare(fixture, planted.chatId);
          const before = await fixture.client.getMessages(planted.chatId);

          await source.corrupt();
          await expectReloadFailurePreserves(fixture, planted.chatId, before);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);

    test('[TLV5-ADOPT.08-SACS-NATIVE-EMPTY-01] replaces the current view from a validly empty native source', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);

      await withIntegrationFixture(`${activeDriver.id}-sacs-native-empty`, async (fixture) => {
        try {
          const planted = await completedChat(fixture, activeDriver, 'NATIVE_EMPTY');
          const source = await nativeHistoryImport.prepare(fixture, planted.chatId);
          const before = await fixture.client.getMessages(planted.chatId);

          await source.empty();
          await fixture.client.reloadChat(planted.chatId);

          const reloaded = await fixture.client.getMessages(planted.chatId);
          expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
          expect(reloaded.messages).toEqual([]);
          expect(readRows(fixture, planted.chatId, reloaded.transcriptViewId)).toEqual([
            expect.objectContaining({ kind: 'session' }),
          ]);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);
  });
}

for (const driverFactory of sacsScriptedDriverFactories.filter((candidate) => (
  isDirectDriver(candidate.id) && candidate.nativeHistoryImport !== null
))) {
  describe(`SACS Direct native history: ${driverFactory.label}`, () => {
    let driver: SacsDriverEnvironment | undefined;

    beforeAll(async () => {
      driver = await driverFactory.start();
    });

    afterAll(async () => {
      await driver?.dispose();
    });

    test('[TLV5-ADOPT.08-SACS-DIRECT-RELOAD-01] reloads the exact provider-owned Direct history', async () => {
      const activeDriver = requireDriver(driver, driverFactory.label);
      await withIntegrationFixture(`${activeDriver.id}-sacs-native-reload`, async (fixture) => {
        try {
          const planted = await completedChat(fixture, activeDriver, 'NATIVE_RELOAD');
          const before = await fixture.client.getMessages(planted.chatId);

          await fixture.client.reloadChat(planted.chatId);

          const reloaded = await fixture.client.getMessages(planted.chatId);
          expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
          expect(conversationalContents(reloaded.messages)).toEqual(planted.contents);
          activeDriver.assertSettled(fixture);
        } finally {
          activeDriver.reset();
        }
      }, activeDriver.fixtureOptions);
    }, SACS_TIMEOUT_MS);

    for (const { caseId, failure } of DIRECT_NATIVE_FAILURE_CASES) {
      test(`${caseId} preserves the view when Direct history is ${failure}`, async () => {
        const activeDriver = requireDriver(driver, driverFactory.label);
        const nativeHistory = driverFactory.nativeHistoryImport;
        if (!nativeHistory) throw new Error(`${driverFactory.label} has no native history facet.`);
        await withIntegrationFixture(
          `${activeDriver.id}-sacs-native-${failure}`,
          async (fixture) => {
            try {
              const planted = await completedChat(fixture, activeDriver, `NATIVE_${failure}`);
              const source = await nativeHistory.prepare(fixture, planted.chatId);
              const before = await fixture.client.getMessages(planted.chatId);

              await source[failure === 'missing' ? 'remove' : 'corrupt']();
              await expectReloadFailurePreserves(fixture, planted.chatId, before);
              activeDriver.assertSettled(fixture);
            } finally {
              activeDriver.reset();
            }
          },
          activeDriver.fixtureOptions,
        );
      }, SACS_TIMEOUT_MS);
    }
  });
}

interface PlantedChat {
  readonly chatId: string;
  readonly contents: string[];
}

async function nativeSessionStatus(fixture: IntegrationFixture, chatId: string) {
  const status = await fixture.client.post<unknown>('/api/v1/chats/native-session-status', { chatId });
  return parseNativeSessionStatus(status);
}

async function completedChat(
  fixture: IntegrationFixture,
  driver: SacsDriverEnvironment,
  label: string,
): Promise<PlantedChat> {
  const firstInput = marker(driver.id, `${label}_FIRST_INPUT`);
  const firstReply = marker(driver.id, `${label}_FIRST_REPLY`);
  const secondInput = marker(driver.id, `${label}_SECOND_INPUT`);
  const secondReply = marker(driver.id, `${label}_SECOND_REPLY`);
  driver.scriptAssistant(fixture, firstReply);
  driver.scriptAssistant(fixture, secondReply);
  const chatId = fixture.newChatId();
  const first = await fixture.client.startChat(driver.startRequest(fixture, {
    chatId,
    projectPath: fixture.dirs.project,
    command: firstInput,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, first.turnId)).type)
    .toBe('agent-run-finished');
  const second = await fixture.client.runChat(driver.runRequest(fixture, {
    chatId,
    command: secondInput,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, second.turnId)).type)
    .toBe('agent-run-finished');
  const contents = [firstInput, firstReply, secondInput, secondReply];
  expect(conversationalContents((await fixture.client.getMessages(chatId)).messages))
    .toEqual(contents);
  return {
    chatId,
    contents,
  };
}

async function updateRegistryChat(
  fixture: IntegrationFixture,
  chatId: string,
  update: (chat: Record<string, unknown>) => void,
): Promise<void> {
  const registryPath = join(fixture.dirs.workspace, 'chats.json');
  const registry = JSON.parse(await readFile(registryPath, 'utf8')) as {
    sessions?: Record<string, Record<string, unknown>>;
  };
  const chat = registry.sessions?.[chatId];
  if (!chat) throw new Error(`SACS chat ${chatId} is missing from the registry.`);
  update(chat);
  await writeFile(registryPath, JSON.stringify(registry));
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

function conversationalContents(messages: readonly { message: ChatMessage }[]): string[] {
  return messages.flatMap(({ message }) => {
    if (message.type === 'user-message' || message.type === 'assistant-message') {
      return [message.content];
    }
    return [];
  });
}

async function expectReloadFailurePreserves(
  fixture: IntegrationFixture,
  chatId: string,
  before: Awaited<ReturnType<IntegrationFixture['client']['getMessages']>>,
): Promise<void> {
  const failure = await fixture.client.reloadChat(chatId).then(
    () => null,
    (error: unknown) => error,
  );
  expect(failure).toBeInstanceOf(GarconWsRequestError);
  expect(failure).toMatchObject({ response: { code: 'HISTORY_LOAD_FAILED' } });

  const after = await fixture.client.getMessages(chatId);
  expect(after.transcriptViewId).toBe(before.transcriptViewId);
  expect(after.lastOrdinal).toBe(before.lastOrdinal);
  expect(after.messages).toEqual(before.messages);
}

function readRows(
  fixture: IntegrationFixture,
  chatId: string,
  viewId: string,
): readonly LedgerRow[] {
  const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
  try {
    return store.tailRows(chatId, viewId, 500);
  } finally {
    store.close();
  }
}

async function readRegistrySessionBinding(fixture: IntegrationFixture, chatId: string) {
  const registryPath = join(fixture.dirs.workspace, 'chats.json');
  const registry = JSON.parse(await readFile(registryPath, 'utf8')) as {
    sessions?: Record<string, Record<string, unknown>>;
  };
  const chat = registry.sessions?.[chatId];
  if (!chat || typeof chat.agentSessionId !== 'string') {
    throw new Error(`SACS chat ${chatId} has no persisted session binding.`);
  }
  return structuredClone({
    agentSessionId: chat.agentSessionId,
    nativeSession: chat.nativeSession ?? null,
    nativeSeedReceipt: chat.nativeSeedReceipt ?? null,
  });
}

