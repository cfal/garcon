import { afterAll, beforeAll, beforeEach, describe, expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import type { AgentRunCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { PermissionMode, ThinkingMode } from '../../../contract/chat-modes.js';
import {
  claudeControlProxyPaths, readClaudeControlLog, type ClaudeControlRecord,
} from '../../support/claude-control-proxy.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { controllerToWorkerDirection, observePending, waitForBulk } from '../../support/executor-bulk-fixture.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment, type ScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { tcpLinkProxy, type ProxyConnection } from '../../support/tcp-link-proxy.js';

const PROXY = fileURLToPath(new URL('../../support/claude-control-proxy.ts', import.meta.url));
const EDITED_FILE = 'synthetic-edit.txt';
const PROMPT = 'Synthetic turn after the restart';
const STARTING_MODEL = 'haiku';

interface Settings {
  readonly model: string;
  readonly permissionMode: PermissionMode;
  readonly thinkingMode: ThinkingMode;
}

interface Scenario {
  readonly name: string;
  readonly heldAt: 'before the request arrives' | 'before Claude confirms' | 'before the reply returns';
  readonly initial: PermissionMode;
  readonly route: 'execution-settings' | 'model';
  readonly patch: Partial<Settings>;
  readonly saved: Partial<Settings>;
  readonly run?: Pick<AgentRunCommandRequest, 'permissionMode'>;
}

const WIDER = { permissionMode: 'acceptEdits' } as const;
const WIDER_WITH_THINKING = { ...WIDER, thinkingMode: 'medium' } as const;
const NARROWER_WITH_MODEL = { model: 'sonnet', permissionMode: 'default' } as const;

const SCENARIOS: readonly Scenario[] = [
  {
    name: 'a saved change the worker never received', heldAt: 'before the request arrives',
    initial: 'default', route: 'execution-settings', patch: WIDER_WITH_THINKING, saved: WIDER_WITH_THINKING,
  },
  {
    name: 'a saved change Claude has not confirmed', heldAt: 'before Claude confirms',
    initial: 'default', route: 'execution-settings', patch: WIDER, saved: WIDER,
  },
  {
    name: 'a saved change Claude has not confirmed and the turn overrides', heldAt: 'before Claude confirms',
    initial: 'default', route: 'execution-settings', patch: WIDER, saved: WIDER, run: { permissionMode: 'default' },
  },
  {
    name: 'an unsaved change Claude has not confirmed', heldAt: 'before Claude confirms',
    initial: 'acceptEdits', route: 'model', patch: NARROWER_WITH_MODEL, saved: { model: STARTING_MODEL, permissionMode: 'acceptEdits' },
  },
  {
    name: 'a saved change the worker applied', heldAt: 'before the reply returns',
    initial: 'default', route: 'execution-settings', patch: WIDER_WITH_THINKING, saved: WIDER_WITH_THINKING,
  },
];

const WORKER_CASES = [
  { worker: 'kept', scenarios: SCENARIOS },
  { worker: 'replaced', scenarios: SCENARIOS.filter(({ heldAt }) => heldAt === 'before Claude confirms') },
] as const;

async function waitFor<T>(description: string, read: () => Promise<T | null | undefined>): Promise<T> {
  const stop = new AbortController();
  const poll = async () => {
    for (;;) {
      const value = await read();
      if (value !== null && value !== undefined) return value;
      await delay(10, undefined, { signal: stop.signal });
    }
  };
  try {
    return await withTimeout(poll(), 20_000, () => `Timed out waiting for ${description}`);
  } finally { stop.abort(); }
}

async function savedSettings(fixture: IntegrationFixture, chatId: string): Promise<Partial<Settings>> {
  const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8')) as {
    sessions: Record<string, Settings>;
  };
  const { model, permissionMode, thinkingMode } = registry.sessions[chatId]!;
  return { model, permissionMode, thinkingMode };
}

async function shownSettings({ client }: IntegrationFixture, chatId: string): Promise<Settings> {
  const { model, permissionMode, thinkingMode } = (await client.getChatSnapshot(chatId)).chat;
  if (!model) throw new Error('Expected the chat to show a model');
  return { model, permissionMode, thinkingMode };
}

function argument(args: readonly string[], name: string): string | undefined {
  const index = args.indexOf(name);
  return index < 0 ? undefined : args[index + 1];
}

function permissionUpdates(log: readonly ClaudeControlRecord[]): unknown[] {
  return log.flatMap(entry => {
    if (entry.kind !== 'received') return [];
    const request = entry.frame.request as { subtype?: unknown; mode?: unknown } | undefined;
    return request?.subtype === 'set_permission_mode' ? [request.mode] : [];
  });
}

function providerSettingsAtPrompt(log: readonly ClaudeControlRecord[]) {
  const promptIndex = log.findIndex(entry => entry.kind === 'received'
    && entry.frame.type === 'user' && JSON.stringify(entry.frame).includes(PROMPT));
  if (promptIndex < 0) throw new Error('The prompt never reached Claude');
  const { pid } = log[promptIndex]!;
  const history = log.slice(0, promptIndex).filter(entry => entry.pid === pid);
  const launch = history.find(entry => entry.kind === 'launched');
  if (!launch) throw new Error('The prompt reached an unrecorded Claude process');
  return {
    permissionMode: permissionUpdates(history).at(-1) ?? argument(launch.args, '--permission-mode'),
    thinkingMode: argument(launch.args, '--effort'),
  };
}

function assertReplyStillHeldWhenTurnStarted(log: readonly ClaudeControlRecord[]): void {
  const heldIndex = log.findIndex(entry => entry.kind === 'reply-held');
  const held = log[heldIndex];
  const next = log.slice(heldIndex + 1).find(entry => entry.pid === held?.pid);
  const startsTurn = next?.kind === 'received'
    && (next.frame.type === 'user' || permissionUpdates([next]).length === 1);
  if (!held || !startsTurn) {
    throw new Error(`The new turn did not start while Claude's permission reply was held, so this run did not test the gap; next event for that process: ${JSON.stringify(next ?? null)}`);
  }
}

async function requestChange(
  fixture: IntegrationFixture, scenario: Scenario, chatId: string, primary: ProxyConnection,
  requests: 'toTarget' | 'fromTarget',
) {
  const { client, executionDirs } = fixture;
  const replies = requests === 'toTarget' ? 'fromTarget' : 'toTarget';
  const paths = claudeControlProxyPaths(executionDirs.root);
  const patch = () => observePending(client.patch(`/api/v1/chats/${scenario.route}`, { chatId, ...scenario.patch }));
  if (scenario.heldAt === 'before the request arrives') {
    primary.hold(requests);
    const change = patch();
    await waitFor('the controller to save the change', async () => {
      const sentBeforeSave = primary.received[requests];
      if (Bun.deepMatch(scenario.patch, await savedSettings(fixture, chatId))) return true;
      primary.forwardHeldThrough(requests, sentBeforeSave);
      return null;
    });
    expect(permissionUpdates(await readClaudeControlLog(paths.log))).toEqual([]);
    return change;
  }
  await writeFile(paths.holdNextReply, 'hold');
  const change = patch();
  const held = await waitFor('Claude to answer the permission change', async () =>
    (await readClaudeControlLog(paths.log)).find(entry => entry.kind === 'reply-held'));
  const confirmed = { pid: held.pid, outcome: 'success', mode: scenario.patch.permissionMode };
  expect(held).toEqual({ kind: 'reply-held', ...confirmed });
  if (scenario.heldAt === 'before the reply returns') {
    primary.hold(replies);
    await writeFile(paths.releaseReply, 'release');
    const afterRelease = await waitFor('the worker to retire Claude for the new thinking level', async () => {
      const entries = (await readClaudeControlLog(paths.log)).filter(entry => entry.pid === held.pid);
      if (!entries.some(entry => entry.kind === 'exited')) return null;
      return entries.slice(entries.findIndex(entry => entry.kind === 'reply-held') + 1);
    });
    expect(afterRelease).toEqual([
      { kind: 'reply-released', ...confirmed },
      { kind: 'input-ended', pid: held.pid },
      { kind: 'exited', pid: held.pid, code: 0 },
    ]);
  }
  expect(permissionUpdates(await readClaudeControlLog(paths.log))).toEqual([scenario.patch.permissionMode]);
  return change;
}

describe('scripted Claude settings across a controller restart', () => {
  let environment: ScriptedClaudeTestEnvironment;
  let model: ScriptedClaudeTestEnvironment['model'];
  let serverEnvironment: ScriptedClaudeTestEnvironment['serverEnvironment'];

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
    ({ model, serverEnvironment } = environment);
  });
  beforeEach(() => model.reset());
  afterAll(() => environment?.dispose());

  for (const executionBackend of remoteBackendsForTrace()) {
    for (const { worker, scenarios } of WORKER_CASES) {
      test.each(scenarios)(`a turn after a controller restart runs with the expected settings after $name, worker ${worker} (${executionBackend})`, async (scenario) => {
        let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
        try {
          await withIntegrationFixture(`scripted-settings-restart-${executionBackend}`, async fixture => {
            await waitForBulk(fixture);
            const { executionDirs } = fixture;
            const paths = claudeControlProxyPaths(executionDirs.root);
            const chatId = fixture.newChatId();
            model.scriptTurn([claudeText('Synthetic first reply')]);
            const started = await fixture.client.startChat({
              ...liveClaudeStartRequest({
                chatId, projectPath: executionDirs.project, command: 'Synthetic first turn', permissionMode: scenario.initial,
              }),
              model: STARTING_MODEL,
            });
            expect(await fixture.client.waitForTurnTerminal(chatId, started.turnId)).toMatchObject({ type: 'agent-run-finished' });
            await fixture.client.waitForProcessing(chatId, false);

            const change = await requestChange(
              fixture, scenario, chatId, proxy!.capture(1), controllerToWorkerDirection(executionBackend),
            );
            expect(change.settled).toBe(false);
            expect(await savedSettings(fixture, chatId)).toMatchObject(scenario.saved);

            const workersBefore = fixture.executionProcessIds.size;
            const workerDials = executionBackend === 'remote-executor-dials';
            if (workerDials) void proxy!.holdConnections();
            await fixture.crashAndRestartGarcon({
              preserveExecutorWorker: worker === 'kept',
              onListenerReady: () => { if (workerDials) proxy!.releaseConnections(); },
            });
            expect(fixture.executionProcessIds.size).toBe(workersBefore + (worker === 'kept' ? 0 : 1));

            const { client } = fixture;
            expect(await shownSettings(fixture, chatId)).toMatchObject(scenario.saved);
            const file = join(executionDirs.project, EDITED_FILE);
            model.scriptTurn([claudeToolUse('toolu_synthetic_edit', 'Write', { file_path: file, content: 'Synthetic edit' })]);
            model.scriptTurn([claudeText('Synthetic final reply')]);
            const requestCursor = model.markRequests();
            const cursor = client.markEvents();
            const run = await client.runChat({
              clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), chatId, command: PROMPT, ...scenario.run,
            });
            const terminal = client.waitForTurnTerminal(chatId, run.turnId, { afterIndex: cursor, timeoutMs: 30_000 });
            const permission = client.waitForTransientPermission(chatId, () => true, { afterIndex: cursor, timeoutMs: 30_000 });
            void permission.catch(() => undefined);
            const asked = await Promise.race([permission, terminal.then(() => null)]);
            if (asked) {
              expect(existsSync(file)).toBe(false);
              await client.sendPermissionDecision({
                clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: asked.permissionOccurrenceId,
                allow: true, alwaysAllow: false,
              });
            }
            const ended = await terminal;
            const shown = await shownSettings(fixture, chatId);
            expect(shown).toMatchObject(scenario.saved);
            const expected = { ...shown, ...scenario.run };
            const log = await readClaudeControlLog(paths.log);
            if (worker === 'kept' && scenario.heldAt === 'before Claude confirms') assertReplyStillHeldWhenTurnStarted(log);
            expect(ended.type).toBe('agent-run-finished');
            const received = providerSettingsAtPrompt(log);
            expect({ ...received, askedBeforeEditing: asked !== null }).toEqual({
              permissionMode: expected.permissionMode, thinkingMode: expected.thinkingMode,
              askedBeforeEditing: expected.permissionMode === 'default',
            });
            const modelRequests = model.requestsSince(requestCursor);
            expect(modelRequests).toHaveLength(2);
            for (const { body } of modelRequests) expect(body.model).toContain(expected.model);
            expect(await readFile(file, 'utf8')).toBe('Synthetic edit');
            model.assertSettled();
          }, {
            executionBackend,
            serverEnvironment,
            interceptExecutorConnection: async url => { proxy = await tcpLinkProxy(url); return proxy.url; },
            resolveServerEnvironment: ({ root }) => ({
              CLAUDE_BINARY: claudeControlProxyPaths(root).executable,
              GARCON_CLAUDE_CONTROL_ROOT: root,
              GARCON_CLAUDE_CONTROL_BINARY: serverEnvironment.CLAUDE_BINARY!,
            }),
            prepareWorkspace: ({ root }) => writeFile(claudeControlProxyPaths(root).executable,
              `#!/usr/bin/env bash\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(PROXY)} "$@"\n`, { mode: 0o700 }),
          });
        } finally {
          await proxy?.close();
        }
      }, 90_000);
    }
  }
});
