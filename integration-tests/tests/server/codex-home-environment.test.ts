import { expect, test } from 'bun:test';
import { access, mkdir, readFile, realpath, rm } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import { dirname, join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentCatalogEntry } from '../../../contract/agents.js';
import { assistantContents } from '../../support/chat-assertions.js';
import type { ConfiguredTestProvider } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';

const FAKE_CODEX = fileURLToPath(new URL('../../support/fake-codex-app-server.ts', import.meta.url));
const SYSTEM_PATH = `${dirname(process.execPath)}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`;

interface ThreadStartRecord {
  threadId: string;
  hasCodexHome: boolean;
  codexHome: string | null;
  modelProvider: string;
}

interface StartedChatResult {
  threadId: string;
  threadFile: string;
  answers: readonly string[];
  terminalType: string;
  start: ThreadStartRecord;
}

test('Codex threads start without CODEX_HOME when unset and keep default sessions in executor HOME', async () => {
  let executorHome = '';
  let logPath = '';
  await withIntegrationFixture(
    'codex-home-unset',
    async (fixture) => {
      const provider = await fixture.client.createOpenAiResponsesProvider(
        fixture.fakeProviders.openAiResponses.baseUrl,
      );
      const codex = await codexCatalogEntry(fixture);
      await removeCodexFolderCreatedBySignInCheck(executorHome);

      const custom = await startCustomCodexChat(fixture, provider, logPath);
      const normal = await startNormalCodexChat(fixture, codex, logPath);

      const defaultSessions = join(executorHome, '.codex', 'sessions');
      for (const chat of [custom, normal]) {
        expect(chat.terminalType).toBe('agent-run-finished');
        expect(chat.answers.length).toBeGreaterThan(0);
        expect(chat.threadFile.startsWith(`${defaultSessions}${sep}`)).toBe(true);
        await access(chat.threadFile);
        expect(chat.start.hasCodexHome).toBe(false);
        expect(chat.start.codexHome).toBeNull();
      }
      expect(custom.start.modelProvider).not.toBe('openai');
      expect(normal.start.modelProvider).toBe('openai');
    },
    {
      resolveServerEnvironment(directories) {
        logPath = join(directories.root, 'codex-unset-thread-starts.jsonl');
        return {
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_THREAD_STARTS_LOG: logPath,
        };
      },
      prepareWorkspace(directories) {
        executorHome = directories.home;
        return Promise.resolve();
      },
    },
  );
}, 90_000);

test('Codex threads get an explicit existing CODEX_HOME value unchanged', async () => {
  let chosenHome = '';
  let logPath = '';
  await withIntegrationFixture(
    'codex-home-explicit',
    async (fixture) => {
      const provider = await fixture.client.createOpenAiResponsesProvider(
        fixture.fakeProviders.openAiResponses.baseUrl,
      );
      const codex = await codexCatalogEntry(fixture);

      const custom = await startCustomCodexChat(fixture, provider, logPath);
      const normal = await startNormalCodexChat(fixture, codex, logPath);

      const chosenSessions = join(await realpath(chosenHome), 'sessions');
      for (const chat of [custom, normal]) {
        expect(chat.terminalType).toBe('agent-run-finished');
        expect(chat.answers.length).toBeGreaterThan(0);
        expect(chat.threadFile.startsWith(`${chosenSessions}${sep}`)).toBe(true);
        await access(chat.threadFile);
        expect(chat.start.hasCodexHome).toBe(true);
        expect(chat.start.codexHome).toBe(chosenHome);
      }
      expect(custom.start.modelProvider).not.toBe('openai');
      expect(normal.start.modelProvider).toBe('openai');
    },
    {
      resolveServerEnvironment(directories) {
        logPath = join(directories.root, 'codex-explicit-thread-starts.jsonl');
        return {
          CODEX_HOME: chosenHomeFor(directories),
          GARCON_CODEX_CLI: FAKE_CODEX,
          PATH: SYSTEM_PATH,
          INTEGRATION_CODEX_STREAMING_TURN: '1',
          INTEGRATION_CODEX_THREAD_STARTS_LOG: logPath,
        };
      },
      async prepareWorkspace(directories) {
        chosenHome = chosenHomeFor(directories);
        await mkdir(chosenHome, { recursive: true });
      },
    },
  );
}, 90_000);

function chosenHomeFor(directories: { root: string }): string {
  return join(directories.root, 'chosen-codex-home');
}

async function removeCodexFolderCreatedBySignInCheck(home: string): Promise<void> {
  await rm(join(home, '.codex'), { recursive: true, force: true });
}

async function codexCatalogEntry(fixture: IntegrationFixture): Promise<AgentCatalogEntry> {
  const codex = (await fixture.client.listAgentCatalog()).agents.find((agent) => agent.id === 'codex');
  if (!codex) throw new Error('Codex integration is missing from the agent catalog');
  return codex;
}

async function startCustomCodexChat(
  fixture: IntegrationFixture,
  provider: ConfiguredTestProvider,
  logPath: string,
): Promise<StartedChatResult> {
  const chatId = fixture.newChatId();
  const started = await fixture.client.startChat({
    origin: 'interactive',
    clientRequestId: randomUUID(),
    clientMessageId: randomUUID(),
    chatId,
    agentId: 'codex',
    projectPath: fixture.executionDirs.project,
    model: provider.model,
    permissionMode: 'default',
    thinkingMode: 'low',
    agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
    command: 'Synthetic custom provider prompt for CODEX_HOME check.',
    apiProviderId: provider.providerId,
    modelEndpointId: provider.endpointId,
  });
  return finishStartedChat(fixture, logPath, chatId, started.turnId);
}

async function startNormalCodexChat(
  fixture: IntegrationFixture,
  codex: AgentCatalogEntry,
  logPath: string,
): Promise<StartedChatResult> {
  const chatId = fixture.newChatId();
  const started = await fixture.client.startChat({
    origin: 'interactive',
    clientRequestId: randomUUID(),
    clientMessageId: randomUUID(),
    chatId,
    agentId: 'codex',
    projectPath: fixture.executionDirs.project,
    model: codex.defaultModel,
    permissionMode: 'default',
    thinkingMode: 'none',
    agentSettings: codex.defaultSettings,
    command: 'Synthetic normal provider prompt for CODEX_HOME check.',
  });
  return finishStartedChat(fixture, logPath, chatId, started.turnId);
}

async function finishStartedChat(
  fixture: IntegrationFixture,
  logPath: string,
  chatId: string,
  turnId: string,
): Promise<StartedChatResult> {
  const terminal = await fixture.client.waitForTurnTerminal(chatId, turnId);
  const answers = assistantContents((await fixture.client.getMessages(chatId)).messages);
  const binding = await waitForPersistedNativeSession({
    directories: fixture.dirs, chatId, agentId: 'codex',
  });
  const threadId = binding.agentSessionId;
  if (!threadId) throw new Error('Persisted chat has no agent session ID');
  const path = binding.nativeSession?.value.path;
  if (typeof path !== 'string' || !path) throw new Error('Persisted native session has no path');
  const records = await readRecords(logPath);
  const start = records.find((record) => record.threadId === threadId);
  if (!start) throw new Error(`No recorded thread start for ${threadId} in ${JSON.stringify(records)}`);
  return { threadId, threadFile: path, answers, terminalType: terminal.type, start };
}

async function readRecords(path: string): Promise<ThreadStartRecord[]> {
  const text = await readFile(path, 'utf8');
  return text
    .trim()
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line) as ThreadStartRecord);
}
