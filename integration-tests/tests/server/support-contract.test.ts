import { describe, expect, mock, spyOn, test } from 'bun:test';
import { access, mkdir, mkdtemp, open, readFile, readdir, realpath, rm, stat, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import * as filesystem from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { connect, createServer, type AddressInfo, type Socket } from 'node:net';
import { HELD_BUFFER_BYTES, tcpLinkProxy, type ProxyConnection } from '../../support/tcp-link-proxy.js';
import { ProtocolError } from 'puppeteer-core';
import {
  antigravityObservation,
  antigravityObservations,
} from '../../support/antigravity-ledger-probe.js';
import { BoundedLog } from '../../support/bounded-log.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { observePending, waitForFileText } from '../../support/executor-bulk-fixture.js';
import { FakeAnthropicServer } from '../../support/fake-anthropic-server.js';
import { FakeClaudeModel } from '../../support/fake-claude-model.js';
import { FAKE_GEMINI_API_KEY, FakeGeminiModel, geminiText } from '../../support/fake-gemini-model.js';
import {
  codexAssistantMessage,
  FakeCodexModel,
} from '../../support/fake-codex-model.js';
import { FakeOpenAiServer } from '../../support/fake-openai-server.js';
import { FakeOpenAiResponsesServer } from '../../support/fake-openai-responses-server.js';
import {
  acceptPermissionReview,
  GarconApiError,
  GarconTestClient,
  isDefiniteStartRefusal,
} from '../../support/garcon-client.js';
import type { PermissionConfirmation, PermissionDestination } from '../../../contract/permission-review.js';
import { DEFAULT_REMOTE_FEATURE_SETTINGS, type RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { StartupPreferencesObserver, StartupPreferencesRevisions } from '../../support/startup-preferences-observer.js';
import { capturePreviewTimeout } from '../../support/browser-preview-timeout.js';
import { browserEnvironment } from '../../support/browser-fixture.js';
import { ExecutionBackendFixture, reusableListenPort } from '../../support/execution-backend.js';
import {
  type GarconProcess, ProcessLog, formatProcessLogs, isolatedEnvironment, pumpLines, redactSensitiveEnvironmentText, type ProcessLogLine,
} from '../../support/garcon-process.js';
import { fakeAnthropicRequestHeaders } from '../../support/anthropic-test-contract.js';
import {
  createCodexRolloutFileName,
  parseCodexRolloutFileName,
} from '../../support/codex-rollout-filename.js';
import { INTEGRATION_OPENAI_API_KEY, fakeOpenAiRequestHeaders } from '../../support/openai-test-contract.js';
import {
  stopLightpandaChild,
  type LightpandaStopChild,
} from '../../support/lightpanda-process.js';
import { performLightpandaAction } from '../../support/lightpanda-action.js';
import {
  assertSensitiveValuesNotPersisted,
  createIntegrationFixture,
  IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  assertScriptedOpenCodePlatform,
  OPENCODE_BINARY,
  OPENCODE_PLUGIN_SEED_FILES,
  OPENCODE_RIPGREP_VERSION,
  OPENCODE_VERSION,
  startScriptedOpenCodeTestEnvironment,
  writeOpenCodePluginSeed,
  writeOpenCodeRipgrepSeed,
} from '../../support/scripted-opencode.js';
import { startScriptedPiTestEnvironment } from '../../support/scripted-pi.js';
import { waitForProxyBaseUrl } from '../../support/live-codex.js';
import { DEFAULT_LIVE_OPENCODE_MODEL } from '../../support/live-opencode.js';
import {
  linuxProcessStartTimeTicks,
  processIdentityAlive,
  readJsonFile,
  stopChildWithEscalation,
  verifyPinnedBinaryVersion,
  waitForBackendReady,
  writeJsonAtomic,
  type BackendReadinessProcess,
  type OpenCodeProcessState,
} from '../../support/opencode-process-supervisor.js';
import { rejectionOf, throwingRejectionOf } from '../../support/promise-assertions.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';
import {
  classifyStrays,
  configDirMarker,
  failingStrays,
  findFixtureStrays,
  linuxUptimeTicks,
  reapFixtureStrays,
  recordStrays,
  strayLine,
  type FixtureStray,
  type ReapedStray,
  type StrayAttribution,
  type StrayProcessTable,
} from '../../support/fixture-strays.js';

class ControlledWebSocket extends EventTarget {
  readyState = 0;

  constructor() {
    super();
    queueMicrotask(() => {
      this.readyState = 1;
      this.dispatchEvent(new Event('open'));
    });
  }

  close(): void {
    this.readyState = 2;
  }

  send(): void {}

  receive(data: string): void {
    this.dispatchEvent(new MessageEvent('message', { data }));
  }

  finishClose(): void {
    this.readyState = 3;
    this.dispatchEvent(new CloseEvent('close', { code: 1000, reason: 'test complete' }));
  }
}

function requestTestClient(baseUrl: string, requestTimeoutMs?: number) {
  return GarconTestClient.connect(baseUrl, {
    createWebSocket: () => {
      const socket = new ControlledWebSocket();
      socket.close = () => socket.finishClose();
      return socket;
    },
    requestTimeoutMs,
  });
}

const REVIEWED_CHAT_ID = '1785337200123456';
const REVIEWED_CHAT_TIMESTAMP = '2026-08-04T12:00:00.000Z';

function reviewedChatSnapshot(transcript: 'available' | 'unavailable' = 'available') {
  return {
    observedAt: REVIEWED_CHAT_TIMESTAMP,
    messageLimit: 1,
    chat: {
      id: REVIEWED_CHAT_ID,
      title: 'Synthetic reviewed chat',
      agentId: 'claude',
      model: null,
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      permissionMode: 'bypassPermissions',
      thinkingMode: 'low',
      agentOwnershipEpoch: 'epoch-1',
      carryOverRevision: 'carry-v1:0',
      projectPath: '/work/project',
      tags: [],
      canReloadFromNativeHistory: true,
      activityStatus: null,
      activity: { createdAt: null, lastActivityAt: null },
    },
    processingPhase: null,
    control: {
      serverInstanceId: 'instance-1',
      queue: { entries: [], steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 },
      version: 0,
      updatedAt: null,
    },
    transientFeed: {
      serverInstanceId: 'instance-1',
      chatId: REVIEWED_CHAT_ID,
      transcriptViewId: 'view-1',
      transientRevision: 0,
      rows: [],
    },
    transcript: transcript === 'unavailable'
      ? { availability: 'unavailable', errorCode: 'TRANSCRIPT_UNAVAILABLE', retryable: true, message: 'Synthetic' }
      : {
        availability: 'available',
        transcriptViewId: 'view-1',
        messages: [],
        lastOrdinal: 0,
        pageOldestOrdinal: 0,
        pageNewestOrdinal: 0,
        nextBeforeOrdinal: null,
        hasMore: false,
      },
  };
}

function reviewedProjectMove(): PermissionConfirmation {
  const destination = {
    agentId: 'claude',
    executorId: 'local',
    projectPath: '/work/project',
    model: '',
    apiProviderId: null,
    modelEndpointId: null,
    modelProtocol: null,
    providerRevision: null,
    permissionMode: 'bypassPermissions',
  } satisfies PermissionDestination;
  return {
    operation: 'project',
    chatId: REVIEWED_CHAT_ID,
    requestId: null,
    agentOwnershipEpoch: 'epoch-1',
    source: destination,
    target: { ...destination, projectPath: '/work/destination' },
  };
}

function captureSetupArtifact() {
  let path = '';
  let cleanupPath = '';
  const root = fileURLToPath(new URL('../../artifacts/server', import.meta.url));
  const log = console.error;
  const report = spyOn(console, 'error').mockImplementation((...args) => {
    const match = /^Integration (cleanup )?diagnostics: (.+)$/.exec(args[0]);
    if (!match || dirname(match[2]) !== root) log(...args);
    else if (match[1]) cleanupPath = match[2];
    else path = match[2];
  });
  return {
    get path() { return path; },
    get cleanupPath() { return cleanupPath; },
    get messages() { return report.mock.calls; },
    async dispose() {
      report.mockRestore();
      if (path) await rm(path, { force: true });
      if (cleanupPath) await rm(cleanupPath, { force: true });
    },
  };
}

function anthropicStreamText(body: string): string {
  return body
    .split('\n')
    .filter((line) => line.startsWith('data: {'))
    .map((line) => JSON.parse(line.slice(6)) as {
      delta?: { type?: string; text?: string };
    })
    .filter((event) => event.delta?.type === 'text_delta')
    .map((event) => event.delta?.text ?? '')
    .join('');
}

describe('integration support contracts', () => {
  test('waits for the complete Codex proxy startup record after file creation', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-codex-proxy-startup-'));
    const serverInfoPath = join(root, 'server-info.json');
    let observed = new Deferred<void>();
    let exitCode: number | null = null;
    const child = {
      get exitCode() {
        observed.resolve();
        return exitCode;
      },
    } satisfies Parameters<typeof waitForProxyBaseUrl>[0];
    let startup: Promise<string> | undefined;
    try {
      startup = waitForProxyBaseUrl(child, serverInfoPath);
      const settledEarly = startup.then(() => {
        throw new Error('Proxy startup accepted an incomplete record.');
      });
      for (const next of ['', '{"port":', '{"port":43210}', '{"port":43210}\n']) {
        await Promise.race([observed.promise, settledEarly]);
        await writeFile(serverInfoPath, next);
        observed = new Deferred<void>();
      }
      expect(await startup).toBe('http://127.0.0.1:43210');
      await settledEarly.catch(() => undefined);
    } finally {
      exitCode = 1;
      await startup?.catch(() => undefined);
      await rm(root, { recursive: true, force: true });
    }
  });

  test('rejects completed invalid Codex proxy metadata and exited partial writers', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-codex-proxy-invalid-'));
    const serverInfoPath = join(root, 'server-info.json');
    try {
      for (const record of ['{\n', 'null\n', '{}\n', '{"port":0}\n', '{"port":65536}\n', '{"port":"43210"}\n']) {
        await writeFile(serverInfoPath, record);
        const error = await waitForProxyBaseUrl({ exitCode: null }, serverInfoPath)
          .catch((error: unknown) => error);
        expect(error).toBeInstanceOf(Error);
        if (record === '{\n') {
          expect(error).toBeInstanceOf(SyntaxError);
        } else {
          expect(error).toMatchObject({ message: 'Live Codex credential proxy wrote invalid startup metadata.' });
        }
      }
      await writeFile(serverInfoPath, '{"port":');
      const error = await waitForProxyBaseUrl({ exitCode: 1 }, serverInfoPath)
        .catch((error: unknown) => error);
      expect(error).toBeInstanceOf(Error);
      expect(error).toMatchObject({ message: 'Live Codex credential proxy exited before startup.' });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('adds only the fixture Node shim to scripted Pi system paths', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-scripted-pi-path-'));
    const environment = startScriptedPiTestEnvironment();
    const directories = {
      root,
      config: join(root, 'config'),
      workspace: join(root, 'workspace'),
      project: join(root, 'project'),
      home: join(root, 'home'),
    };

    try {
      await Promise.all(Object.values(directories).map((directory) => (
        mkdir(directory, { recursive: true })
      )));
      await environment.prepareWorkspace(directories);

      const pathEntries = environment.serverEnvironment.PATH.split(':');
      const fixtureBin = join(directories.home, '.garcon-test-bin');
      const runnerNode = Bun.which('node');
      expect(runnerNode).not.toBeNull();
      expect(pathEntries).toEqual([
        fixtureBin,
        '/usr/local/sbin',
        '/usr/local/bin',
        '/usr/sbin',
        '/usr/bin',
        '/sbin',
        '/bin',
      ]);
      expect(await realpath(join(fixtureBin, 'node'))).toBe(await realpath(runnerNode!));
    } finally {
      environment.dispose();
      await rm(root, { recursive: true, force: true });
    }
  });

  test('exposes only the OpenCode shim and system commands to the provider runtime', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-scripted-opencode-path-'));
    const environment = startScriptedOpenCodeTestEnvironment();
    const directories = {
      root,
      config: join(root, 'config'),
      workspace: join(root, 'workspace'),
      project: join(root, 'project'),
      home: join(root, 'home'),
    };

    try {
      const pathEntries = environment.resolveServerEnvironment(directories).PATH.split(':');
      expect(pathEntries[0]).toBe(join(root, 'opencode', 'bin'));
      expect(pathEntries).not.toContain(dirname(process.execPath));
      expect(pathEntries.slice(1)).toEqual([
        '/usr/local/sbin',
        '/usr/local/bin',
        '/usr/sbin',
        '/usr/bin',
        '/sbin',
        '/bin',
      ]);
    } finally {
      environment.dispose();
      await rm(root, { recursive: true, force: true });
    }
  });

  test('browser page loads use the web deadline while explicit request timeouts take precedence', async () => {
    const server = Bun.serve({
      hostname: '127.0.0.1', port: 0,
      fetch: request => Response.json({ method: request.method, pathname: new URL(request.url).pathname }),
    });
    const timer = spyOn(AbortSignal, 'timeout');
    const tabs = '/api/v1/browser/tabs';
    try {
      for (const requestTimeoutMs of [undefined, 12_345, 20_000, 60_000]) {
        const client = await requestTestClient(server.url.origin + '/tools/preview', requestTimeoutMs);
        try {
          for (const [method, path, expected, pathname] of [
            ['POST', tabs, 45_000],
            ['POST', tabs + '/navigate', 45_000],
            ['post', tabs + '?executorId=local', 45_000],
            ['PoSt', tabs + '/navigate?executorId=local', 45_000],
            ['POST', '/../api/v1/browser/tabs', 20_000, '/tools/api/v1/browser/tabs'],
            ['POST', '/../preview/api/v1/browser/tabs', 45_000, '/tools/preview/api/v1/browser/tabs'],
            ['POST', '/../api/v1/browser/tabs/navigate', 20_000, '/tools/api/v1/browser/tabs/navigate'],
            ['POST', '/../preview/api/v1/browser/tabs/navigate', 45_000, '/tools/preview/api/v1/browser/tabs/navigate'],
            ['GET', tabs, 20_000],
            ['DELETE', tabs, 20_000],
            ['PUT', tabs, 20_000],
            ['GET', tabs + '/navigate', 20_000],
            ['POST', tabs + '/automate', 20_000],
            ['POST', tabs + '/dialog', 20_000],
            ['POST', tabs + '/extra', 20_000],
            ['POST', tabs + '/', 20_000],
            ['POST', tabs + '/control', 20_000],
            ['POST', tabs + '/navigate/other', 20_000],
            ['POST', '/api/v1/api-providers', 20_000],
          ] as const) {
            timer.mockClear();
            const response = await client.fetch(path, { method });
            expect(await response.json()).toEqual({
              method: method.toUpperCase(),
              pathname: pathname ?? '/tools/preview' + path.split('?')[0],
            });
            expect(timer.mock.calls).toEqual([[requestTimeoutMs ?? expected]]);
          }
          for (const override of [750, 20_000, 65_000]) {
            timer.mockClear();
            await client.post(tabs, {}, { requestTimeoutMs: override });
            expect(timer.mock.calls).toEqual([[override]]);
          }
          timer.mockClear();
          await client.get(tabs);
          expect(timer.mock.calls).toEqual([[requestTimeoutMs ?? 20_000]]);
        } finally {
          await client.close();
        }
      }
    } finally {
      timer.mockRestore();
      server.stop(true);
    }
  });

  test('browser page loads preserve caller cancellation and report the selected deadline', async () => {
    const arrived = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    const server = Bun.serve({
      hostname: '127.0.0.1', port: 0,
      async fetch() {
        arrived.resolve();
        await release.promise;
        return Response.json({});
      },
    });
    const client = await requestTestClient(server.url.origin);
    try {
      const cancel = new AbortController();
      const path = '/api/v1/browser/tabs/navigate?executorId=local';
      const pending = client.fetch(path, { method: 'POST', signal: cancel.signal });
      await arrived.promise;
      cancel.abort();
      expect(await rejectionOf(pending)).toMatchObject({ name: 'AbortError' });
      const delayed = client.fetch(path, { method: 'PoSt', body: '{}' }, { requestTimeoutMs: 50 });
      expect(await rejectionOf(delayed)).toMatchObject({
        message: 'POST /api/v1/browser/tabs/navigate did not respond within 50 ms',
      });
      expect(() => client.fetch('//other.invalid/api/v1/browser/tabs', { method: 'POST' })).toThrow('app-relative');
    } finally {
      release.resolve();
      await client.close();
      server.stop(true);
    }
  });

  test('a recovered preview timeout cannot mask a controller stop failure after browser exit', async () => {
    const timeout = new Error('POST /api/v1/browser/tabs did not respond within 20000 ms');
    const stopFailure = new Error('Garcon graceful shutdown exited with code 1.');
    const writeDiagnostics = mock(async () => 'synthetic-preview.json');
    const browserExit = mock(async () => {});
    const create = spyOn(IntegrationFixture, 'create').mockImplementation(async options => ({
      writeDiagnostics,
      describe: () => '',
      dispose: async () => {
        await options?.afterGarconStop?.({} as IntegrationFixture['dirs']);
        throw stopFailure;
      },
    } as unknown as IntegrationFixture));
    try {
      const result = capturePreviewTimeout('preview-stop', async () => ({
        error: timeout, blocked: { controller: [], worker: [] },
      }), { afterGarconStop: browserExit });
      expect(await rejectionOf(result)).toBe(stopFailure);
      expect(browserExit).toHaveBeenCalledTimes(1);
      expect(writeDiagnostics).toHaveBeenNthCalledWith(1, 'preview-stop', timeout);
      expect(writeDiagnostics).toHaveBeenNthCalledWith(2, 'preview-stop', stopFailure);
    } finally {
      create.mockRestore();
    }
  });

  test('browser fixtures enable phase diagnostics and retain them across process log rollover', () => {
    expect(isolatedEnvironment('/synthetic', browserEnvironment()).GARCON_LOG_LEVEL).toBe('debug');
    const log = new ProcessLog();
    const start = { text: '[stdout] [browser-controller] phase=open start_ms=1', receivedAt: 1 };
    const finish = { text: '[stdout] [browser-worker] phase=attach outcome=ok elapsed_ms=2', receivedAt: 3 };
    log.push(start);
    for (let i = 0; i < 2_001; i++) log.push({ text: 'ordinary', receivedAt: 2 });
    log.push(finish);
    const lines = log.values();
    expect(lines.filter(line => line.text !== 'ordinary')).toEqual([start, finish]);
    expect(lines).toHaveLength(2_001);
  });

  test('redacts credential environment values from process diagnostics', () => {
    const text = 'key=sk-testing-secret token=auth-testing-secret path=/tmp/test-home';
    expect(redactSensitiveEnvironmentText(text, {
      OPENAI_API_KEY: 'sk-testing-secret',
      ANTHROPIC_AUTH_TOKEN: 'auth-testing-secret',
      HOME: '/tmp/test-home',
    })).toBe('key=[REDACTED] token=[REDACTED] path=/tmp/test-home');
  });

  test('audits persisted credentials while provider temporary files disappear', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-sensitive-race-'));
    const temporary = join(root, 'temporary-index');
    const sensitive = 'synthetic-persisted-credential';
    await writeFile(temporary, 'temporary data');
    const read = spyOn(filesystem, 'readFile').mockRejectedValueOnce(
      Object.assign(new Error('Synthetic expired temporary index'), { code: 'ENOENT' }),
    );
    try {
      await assertSensitiveValuesNotPersisted({ directory: root, diagnostics: {}, values: [sensitive] });
      expect(read).toHaveBeenCalledWith(temporary);
      await rm(temporary);
      expect(await rejectionOf(access(temporary))).toMatchObject({ code: 'ENOENT' });
      await writeFile(join(root, 'persisted'), sensitive);
      expect(await rejectionOf(assertSensitiveValuesNotPersisted({ directory: root, diagnostics: {}, values: [sensitive] })))
        .toMatchObject({ message: 'A sensitive integration credential was persisted by the test workflow.' });
      read.mockRejectedValueOnce(Object.assign(new Error('Synthetic read denied'), { code: 'EACCES' }));
      expect(await rejectionOf(assertSensitiveValuesNotPersisted({ directory: root, diagnostics: {}, values: [sensitive] })))
        .toMatchObject({ code: 'EACCES' });
    } finally { read.mockRestore(); await rm(root, { recursive: true, force: true }); }
  });

  test('rejects persisted sensitive values without echoing them', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-sensitive-audit-'));
    const sensitiveValue = 'credential-value-that-must-not-escape';
    try {
      const nested = join(root, 'nested');
      await mkdir(nested);
      await writeFile(join(nested, 'safe.txt'), 'ordinary diagnostic content');
      expect(await assertSensitiveValuesNotPersisted({
        directory: root,
        diagnostics: { status: 'safe' },
        values: [sensitiveValue],
      })).toBeUndefined();

      let diagnosticError: unknown;
      try {
        await assertSensitiveValuesNotPersisted({
          directory: root,
          diagnostics: { unexpected: sensitiveValue },
          values: [sensitiveValue],
        });
      } catch (error) {
        diagnosticError = error;
      }
      expect(diagnosticError).toBeInstanceOf(Error);
      expect((diagnosticError as Error).message).toBe(
        'A sensitive integration credential was persisted by the test workflow.',
      );
      expect((diagnosticError as Error).message).not.toContain(sensitiveValue);

      await writeFile(join(nested, 'unsafe.txt'), sensitiveValue);
      let fileError: unknown;
      try {
        await assertSensitiveValuesNotPersisted({
          directory: root,
          diagnostics: { status: 'safe' },
          values: [sensitiveValue],
        });
      } catch (error) {
        fileError = error;
      }
      expect(fileError).toBeInstanceOf(Error);
      expect((fileError as Error).message).toBe(
        'A sensitive integration credential was persisted by the test workflow.',
      );
      expect((fileError as Error).message).not.toContain(sensitiveValue);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('resolves directory-derived environment once and lets resolver values win', async () => {
    const resolutionRoots: string[] = [];
    const fixture = await createIntegrationFixture({
      serverEnvironment: {
        GARCON_CONTRACT_MARKER: 'static',
        GARCON_CONTRACT_SECRET_TOKEN: 'static-secret-value',
      },
      resolveServerEnvironment: (directories) => {
        resolutionRoots.push(directories.root);
        return {
          GARCON_CONTRACT_MARKER: 'resolver',
          GARCON_CONTRACT_SECRET_TOKEN: 'resolver-secret-value',
        };
      },
    });
    try {
      expect(resolutionRoots).toEqual([fixture.dirs.root]);
      await access(join(fixture.dirs.home, 'tmp'));
      await writeFile(join(fixture.dirs.root, 'overridden.txt'), 'static-secret-value');
      await fixture.restartGarcon();
      await fixture.crashAndRestartGarcon();
      expect(resolutionRoots).toEqual([fixture.dirs.root]);
    } finally {
      await fixture.dispose();
    }
  }, 120_000);

  test.each([
    ...[
      'OPENCODE_DB',
      'OPENCODE_CONFIG',
      'OPENCODE_TEST_MANAGED_CONFIG_DIR',
      'XDG_CONFIG_HOME',
      'XDG_DATA_HOME',
      'XDG_STATE_HOME',
      'XDG_CACHE_HOME',
      'TMPDIR',
      'npm_config_cache',
      'GARCON_TEST_OPENCODE_PROCESS_STATE',
      'GARCON_TEST_OPENCODE_PROXY_DIR',
    ].map(key => [key, ''] as const),
    ['XDG_DATA_HOME', `${sep}.${sep}`] as const,
  ])('rejects a shared remote %s path before launch (worker suffix: %j)', async (key, suffix) => {
    const start = spyOn(ExecutionBackendFixture.prototype, 'start').mockRejectedValue(
      new Error('Execution backend launched before path validation'),
    );
    const executorEnvironment: Record<string, string> = {};
    const artifact = captureSetupArtifact();
    try {
      expect(await throwingRejectionOf(createIntegrationFixture({
        executionBackend: 'remote-controller-dials',
        resolveServerEnvironment: (directories) => {
          const path = join(directories.root, 'shared-state');
          executorEnvironment[key] = path + suffix;
          return { [key]: path };
        },
        executorEnvironment,
      }))).toThrow(`Remote integration fixture requires distinct controller and worker ${key} paths.`);
      expect(start).not.toHaveBeenCalled();
    } finally {
      start.mockRestore();
      await artifact.dispose();
    }
  });

  test.each(['local', 'remote-controller-dials', 'remote-executor-dials'] as const)(
    'runs cleanup after controller and worker termination but before root removal (%s)', async (executionBackend) => {
    const observations: Array<{ rootExisted: boolean; garconRunning: boolean; runningPids: number[] }> = [];
    let fixture: IntegrationFixture | undefined;
    let pids: number[] = [];
    fixture = await createIntegrationFixture({
      executionBackend,
      afterGarconStop: async (directories) => {
        observations.push({
          rootExisted: await access(directories.root).then(() => true, () => false),
          garconRunning: fixture?.garcon.isRunning ?? false,
          runningPids: pids.filter(pid => {
            try { process.kill(pid, 0); return true; }
            catch (error) {
              if ((error as NodeJS.ErrnoException).code === 'ESRCH') return false;
              throw error;
            }
          }),
        });
      },
    });
    const root = fixture.dirs.root;
    try {
      expect(fixture.garcon.pid).not.toBeNull();
      pids = [...new Set([fixture.garcon.pid!, fixture.garcon.localWorkerPid, ...fixture.executionProcessIds])];
      expect(pids).toHaveLength(executionBackend === 'local' ? 2 : 3);
      for (const pid of pids) expect(() => process.kill(pid, 0)).not.toThrow();
    } finally {
      await fixture.dispose();
    }
    expect(observations).toEqual([{ rootExisted: true, garconRunning: false, runningPids: [] }]);
    expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
  }, 120_000);

  test('reports a delayed provider setup before closing the partial fixture', async () => {
    const secret = 'synthetic-private-fixture-value';
    const requests: string[] = [];
    const delayed = new Deferred<Response>();
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(request) {
        requests.push(`${request.method} ${new URL(request.url).pathname}`);
        return requests.length === 1
          ? Response.json({ id: 'provider', endpoints: [{ id: 'endpoint' }], private: secret })
          : delayed.promise;
      },
    });
    let socket!: ControlledWebSocket;
    const client = await GarconTestClient.connect(server.url.origin, {
      authToken: secret,
      createWebSocket: () => {
        socket = new ControlledWebSocket();
        return socket;
      },
      requestTimeoutMs: 150,
    });
    const stop = mock(async () => {});
    const start = spyOn(ExecutionBackendFixture.prototype, 'start').mockResolvedValue({
      baseUrl: server.url.origin, authToken: secret, diagnosticLogs: [secret], isRunning: true, stop,
    } as unknown as GarconProcess);
    const backendStop = spyOn(ExecutionBackendFixture.prototype, 'stop');
    const connectClient = spyOn(GarconTestClient, 'connect').mockResolvedValue(client);
    const artifact = captureSetupArtifact();
    const providerStops = [
      spyOn(FakeOpenAiServer.prototype, 'stop'),
      spyOn(FakeOpenAiResponsesServer.prototype, 'stop'),
      spyOn(FakeAnthropicServer.prototype, 'stop'),
    ];
    let root = '';
    let writtenBeforeClose = false;
    const responses = spyOn(client, 'createOpenAiResponsesProvider');
    const ping = spyOn(client, 'ping').mockResolvedValue({} as Awaited<ReturnType<GarconTestClient['ping']>>);
    socket.close = () => {
      writtenBeforeClose = existsSync(artifact.path);
      socket.finishClose();
    };
    try {
      const failure = await rejectionOf(createIntegrationFixture({
        executionBackend: 'local',
        serverEnvironment: { TEST_TOKEN: secret },
        extraDiagnostics: () => ({ secret }),
        afterGarconStop: async (dirs) => { root = dirs.root; },
      }));
      expect(requests).toEqual(['POST /api/v1/api-providers', 'POST /api/v1/api-providers']);
      expect(responses).toHaveBeenCalledTimes(1);
      const providerRequest = responses.mock.results[0].value;
      if (!(providerRequest instanceof Promise)) throw new Error('Expected a provider request promise');
      expect(failure).toBe(await rejectionOf(providerRequest));
      expect((failure as Error).message).toBe('POST /api/v1/api-providers did not respond within 150 ms');
      expect(socket.readyState).toBe(3);
      expect(stop).toHaveBeenCalledTimes(1);
      expect(backendStop).toHaveBeenCalledTimes(1);
      for (const providerStop of providerStops) expect(providerStop).toHaveBeenCalledTimes(1);
      expect(root).not.toBe('');
      expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
      expect(writtenBeforeClose).toBe(true);
      const contents = await readFile(artifact.path, 'utf8');
      expect(contents).not.toContain(secret);
      expect(contents).not.toContain(root);
      expect(contents).not.toContain(INTEGRATION_OPENAI_API_KEY);
      const diagnostic = JSON.parse(contents);
      expect(diagnostic).toMatchObject({
        executionBackend: 'local',
        failedPhase: 'openai-responses-provider',
        failure: { kind: 'timeout', timeoutMs: 150 },
        controller: { running: true, logLineCount: 1 },
        client: { httpStatuses: [200] },
      });
      expect(diagnostic.phases.at(-2).phase).toBe('openai-provider');
      expect(diagnostic.phases.at(-1).phase).toBe(diagnostic.failedPhase);
      expect(diagnostic.phases.at(-1).elapsedMs).toBeGreaterThan(0);
    } finally {
      for (const spy of [start, backendStop, connectClient, responses, ping, ...providerStops]) {
        spy.mockRestore();
      }
      delayed.resolve(new Response());
      server.stop(true);
      await artifact.dispose();
    }
  });

  test('preserves supervisor ownership separately when a post-start setup and stop hook both fail', async () => {
    const secret = 'synthetic-private-detail';
    const original = new Error(secret);
    const stop = mock(async () => {});
    const start = spyOn(ExecutionBackendFixture.prototype, 'start').mockResolvedValue({
      baseUrl: 'http://localhost', authToken: secret, diagnosticLogs: [secret], isRunning: true, stop,
    } as unknown as GarconProcess);
    const connectClient = spyOn(GarconTestClient, 'connect').mockRejectedValue(original);
    const artifact = captureSetupArtifact();
    const ownership = {
      generationId: crypto.randomUUID(),
      wrapperPid: 123, wrapperStartTimeTicks: '456',
      providerPid: 234, providerStartTimeTicks: '567',
      providerOwnedProcesses: [{ pid: 345, startTimeTicks: '678' }],
    };
    let root = '';
    let stopped = false;
    try {
      const failure = await rejectionOf(createIntegrationFixture({
        executionBackend: 'local',
        redactSensitiveDiagnostics: true,
        prepareWorkspace: async (dirs) => {
          root = dirs.root;
          const directory = join(root, 'opencode', 'process-state');
          await mkdir(directory, { recursive: true });
          await writeFile(join(directory, 'wrapper-123.json'), JSON.stringify({
            ...ownership, backendUrl: secret, providerOwnedProcesses: [{ ...ownership.providerOwnedProcesses[0], secret }],
          }));
          await writeFile(join(directory, 'wrapper-234.json'), secret);
          await writeFile(join(root, 'opencode', 'opencode.json'), secret);
        },
        afterGarconStop: async () => {
          stopped = stop.mock.calls.length === 1;
          throw new Error(secret);
        },
      }));
      expect(failure).toBe(original);
      expect(stopped).toBe(true);
      expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
      expect(JSON.stringify(artifact.messages)).not.toContain(secret);
      const setup = await readFile(artifact.path, 'utf8');
      expect(setup).not.toContain(secret);
      expect(JSON.parse(setup).failedPhase).toBe('connect');
      expect(artifact.cleanupPath).toBe(artifact.path.replace('fixture-setup-', 'fixture-cleanup-'));
      const cleanup = await readFile(artifact.cleanupPath, 'utf8');
      expect(cleanup).not.toContain(secret);
      expect(JSON.parse(cleanup)).toEqual({
        failedHook: 'afterGarconStop',
        supervisors: [{ owner: 'opencode', ...ownership }],
      });
    } finally {
      start.mockRestore();
      connectClient.mockRestore();
      await artifact.dispose();
    }
  });

  test('releases partially started providers when diagnostics and cleanup hooks fail', async () => {
    const original = new Error('synthetic private setup detail');
    const start = spyOn(FakeOpenAiResponsesServer, 'start').mockImplementation(() => { throw original; });
    const stop = spyOn(FakeOpenAiServer.prototype, 'stop');
    const write = spyOn(filesystem, 'writeFile').mockRejectedValue(new Error('synthetic private write detail'));
    const report = spyOn(console, 'error').mockImplementation(() => {});
    let root = '';
    try {
      const failure = await rejectionOf(createIntegrationFixture({
        executionBackend: 'local',
        redactSensitiveDiagnostics: true,
        afterGarconStop: async (dirs) => {
          root = dirs.root;
          throw new Error('synthetic private hook detail');
        },
      }));
      expect(failure).toBe(original);
      expect(write).toHaveBeenCalledTimes(2);
      expect(write.mock.calls[1][1]).toContain('"failedHook": "afterGarconStop"');
      expect(write.mock.calls[0][1]).toContain('"failedPhase": "fake-providers"');
      expect(write.mock.calls[0][1]).not.toContain(original.message);
      expect(JSON.stringify(report.mock.calls)).not.toContain('synthetic private');
      expect(stop).toHaveBeenCalledTimes(1);
      expect(root).not.toBe('');
      expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
    } finally {
      for (const spy of [start, stop, write, report]) spy.mockRestore();
    }
  });

  test('runs cleanup after a failed fixture creation', async () => {
    const hookCalls: string[] = [];
    let creationError: unknown;
    const artifact = captureSetupArtifact();
    try {
      await createIntegrationFixture({
        prepareWorkspace: async (directories) => {
          hookCalls.push(`prepare:${directories.root}`);
          throw new Error('deliberate create failure');
        },
        afterGarconStop: async (directories) => {
          hookCalls.push(`cleanup:${directories.root}`);
        },
      });
    } catch (error) {
      creationError = error;
    } finally {
      await artifact.dispose();
    }
    expect((creationError as Error).message).toContain('deliberate create failure');
    expect(hookCalls).toHaveLength(2);
    expect(hookCalls[0].replace('prepare:', '')).toBe(hookCalls[1].replace('cleanup:', ''));
  }, 120_000);

  test.each(['restartGarcon', 'crashAndRestartGarcon'] as const)(
    '%s cannot hide an unexpected outgoing controller exit', async (restart) => {
    const fixture = await createIntegrationFixture({ executionBackend: 'local' });
    const outgoing = fixture.garcon;
    let beforeStartCalled = false;
    try {
      expect(outgoing.pid).not.toBeNull();
      process.kill(outgoing.pid!, 'SIGKILL');
      const deadline = Date.now() + 5_000;
      while (outgoing.isRunning && Date.now() < deadline) await Bun.sleep(10);
      expect(outgoing.isRunning).toBe(false);
      expect(await throwingRejectionOf(fixture[restart]({
        beforeStart: async () => { beforeStartCalled = true; },
      }))).toThrow('Garcon exited unexpectedly');
      expect(beforeStartCalled).toBe(false);
      expect(fixture.garcon).toBe(outgoing);
    } finally {
      try {
        const failure = await rejectionOf(fixture.dispose());
        expect(failure).toBeInstanceOf(AggregateError);
        expect((failure as AggregateError).errors.some(error =>
          error instanceof Error && error.message.includes('Garcon exited unexpectedly'))).toBe(true);
      } finally {
        await rm(fixture.dirs.root, { recursive: true, force: true });
      }
    }
  }, 60_000);

  test('cleans fixture resources when the environment resolver throws', async () => {
    let root = '';
    const cleanupRoots: string[] = [];
    expect(await throwingRejectionOf(createIntegrationFixture({
      resolveServerEnvironment: (directories) => {
        root = directories.root;
        throw new Error('deliberate resolver failure');
      },
      afterGarconStop: async (directories) => {
        cleanupRoots.push(directories.root);
      },
    }))).toThrow('deliberate resolver failure');

    expect(cleanupRoots).toEqual([root]);
    expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
  });

  test('includes diagnostic extensions and process log receive times in failure artifacts', async () => {
    let failure: unknown;
    try {
      await withIntegrationFixture('support-contract-extensions', async () => {
        throw new Error('deliberate diagnostics failure');
      }, {
        extraDiagnostics: (directories) => ({ marker: 'extension-value', root: directories.root }),
      });
    } catch (error) {
      failure = error;
    }
    expect((failure as Error).message).toContain('deliberate diagnostics failure');
    const artifactMatch = /Integration diagnostics: (\S+)/.exec((failure as Error).message);
    expect(artifactMatch).not.toBeNull();
    try {
      const artifact = JSON.parse(await readFile(artifactMatch![1], 'utf8')) as {
        extensions?: { marker?: string };
        executionBackend: string;
        processRuns: Array<{ serverLogs: string[] }>;
        workerLogs: string[];
      };
      expect(artifact.extensions?.marker).toBe('extension-value');
      const serverLogs = artifact.processRuns.flatMap(run => run.serverLogs);
      expect(serverLogs.length).toBeGreaterThan(0);
      if (artifact.executionBackend !== 'local') expect(artifact.workerLogs.length).toBeGreaterThan(0);
      for (const line of [...serverLogs, ...artifact.workerLogs]) {
        expect(line).toMatch(/^\[recv \d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z\] /);
      }
    } finally {
      await rm(artifactMatch![1], { force: true });
    }
  }, 120_000);

  test('retains a typed HTTP failure in credential-safe logs and artifacts without the body', async () => {
    const secret = 'SYNTHETIC_PRIVATE_PROVIDER_DETAIL';
    const failure = await rejectionOf(withIntegrationFixture('support-contract-http-failure', async () => {
      throw new GarconApiError(500, {
        success: false, errorCode: 'INTERNAL_ERROR', error: secret, retryable: true,
      }, 'POST', '/api/v1/chats/fork');
    }, { redactSensitiveDiagnostics: true }));
    expect(failure).toBeInstanceOf(Error);
    const message = (failure as Error).message;
    const artifact = /Integration diagnostics: (\S+)/.exec(message)?.[1];
    if (!artifact) throw new Error('Missing credential-safe diagnostic artifact');
    try {
      expect(message).toContain('HTTP failure: 500 (INTERNAL_ERROR)');
      expect(message).not.toContain(secret);
      const contents = await readFile(artifact, 'utf8');
      expect(contents).not.toContain(secret);
      expect(JSON.parse(contents).error).toEqual({
        name: 'GarconApiError', status: 500, errorCode: 'INTERNAL_ERROR',
        message: '[REDACTED]', stack: expect.stringContaining('[REDACTED]'),
      });
    } finally {
      await rm(artifact, { force: true });
    }
  });

  test.each([false, true])('writes teardown-only diagnostics with redaction=%s', async (redact) => {
    let root = '';
    let artifactPath = '';
    const marker = 'synthetic-private-cleanup-detail';
    try {
      const failure = await rejectionOf(withIntegrationFixture('support-contract-teardown', async (fixture) => {
        root = fixture.dirs.root;
      }, {
        redactSensitiveDiagnostics: redact,
        afterGarconStop: async () => { throw new Error(marker); },
        extraDiagnostics: () => ({ marker }),
      }));
      expect(failure).toBeInstanceOf(Error);
      const message = (failure as Error).message;
      const match = /Integration diagnostics: (\S+)/.exec(message);
      expect(match).not.toBeNull();
      artifactPath = match![1];
      const contents = await readFile(artifactPath, 'utf8');
      const artifact = JSON.parse(contents);
      expect(artifact.testName).toBe('support-contract-teardown');
      if (redact) {
        expect(contents).not.toContain(marker);
        expect(contents).not.toContain(root);
        expect(message).not.toContain(marker);
        expect(await rejectionOf(access(root))).toMatchObject({ code: 'ENOENT' });
      } else {
        expect(artifact.extensions.marker).toBe(marker);
        expect((failure as AggregateError).errors[0].message).toBe(marker);
      }
    } finally {
      if (artifactPath) await rm(artifactPath, { force: true });
      if (root) await rm(root, { recursive: true, force: true });
    }
  }, 120_000);

  test('escalates a stuck supervised child from SIGTERM to SIGKILL', async () => {
    const child = Bun.spawn(
      [process.execPath, '-e', 'process.on("SIGTERM", () => {}); console.log("ready"); setInterval(() => {}, 1000);'],
      { stdin: 'ignore', stdout: 'pipe', stderr: 'ignore' },
    );
    const reader = child.stdout.getReader();
    const signals: Array<NodeJS.Signals | undefined> = [];
    try {
      let output = '';
      await withTimeout((async () => {
        while (!output.includes('ready\n')) {
          const { value, done } = await reader.read();
          if (done) throw new Error('Child exited before installing its TERM handler');
          output += new TextDecoder().decode(value);
        }
      })(), 5_000, () => 'Child did not install its TERM handler');
      const exitCode = await withTimeout(stopChildWithEscalation({
        exited: child.exited,
        kill: signal => { signals.push(signal); child.kill(signal); },
      }, 50), 5_000, () => 'Child did not exit after escalation');
      expect(signals).toEqual(['SIGTERM', 'SIGKILL']);
      expect(child.signalCode).toBe('SIGKILL');
      expect(exitCode).not.toBe(0);
    } finally {
      if (child.exitCode === null) child.kill('SIGKILL');
      await child.exited;
      await reader.cancel();
      reader.releaseLock();
    }
  });

  test('reads only newline-terminated Antigravity ledger observations while the probe appends', async () => {
    const home = await mkdtemp(join(tmpdir(), 'garcon-agy-probe-'));
    try {
      const fixture = {
        executionDirs: { root: home, config: home, workspace: home, project: home, home },
      } satisfies Pick<IntegrationFixture, 'executionDirs'>;
      const path = join(home, 'agy-ledger-observations.jsonl');
      const initialize = JSON.stringify({ method: 'initialize', source: 'synthetic-source', texts: [], rows: [] });
      const prompt = JSON.stringify({
        method: 'session/prompt', source: 'synthetic-source', texts: ['Synthetic prompt'], rows: [],
      });
      const torn = prompt.slice(0, prompt.indexOf('Synthetic prompt') + 'Synthetic '.length);
      await writeFile(path, `${initialize}\n${torn}`);
      expect(await antigravityObservations(fixture)).toEqual([JSON.parse(initialize)]);
      await writeFile(path, `${initialize}\n${prompt}\n`);
      expect(await antigravityObservations(fixture)).toEqual([JSON.parse(initialize), JSON.parse(prompt)]);
    } finally {
      await rm(home, { recursive: true, force: true });
    }
  });

  test('waits through a missing Antigravity observation log but surfaces a corrupted record', async () => {
    const home = await mkdtemp(join(tmpdir(), 'garcon-agy-probe-'));
    try {
      const fixture = {
        executionDirs: { root: home, config: home, workspace: home, project: home, home },
      } satisfies Pick<IntegrationFixture, 'executionDirs'>;
      const path = join(home, 'agy-ledger-observations.jsonl');
      const initialize = JSON.stringify({ method: 'initialize', source: 'synthetic-source', texts: [], rows: [] });
      const waiting = antigravityObservation(fixture, 'initialize', 5_000);
      await Bun.sleep(60);
      await writeFile(path, `${initialize}\n`);
      expect(await waiting).toEqual(JSON.parse(initialize));

      await writeFile(path, `${initialize}\n{"method":"session/prompt",\n`);
      expect(await throwingRejectionOf(antigravityObservation(fixture, 'session/prompt', 5_000)))
        .toThrow(SyntaxError);
    } finally {
      await rm(home, { recursive: true, force: true });
    }
  });

  test('reads only complete atomic JSON snapshots', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-atomic-json-'));
    try {
      const path = join(root, 'state.json');
      expect(await readJsonFile(path)).toBeNull();
      const writes: Promise<void>[] = [];
      for (let index = 0; index < 50; index += 1) {
        writes.push(writeJsonAtomic(path, { index, payload: 'x'.repeat(2_000) }));
      }
      await Promise.all(writes);
      const snapshot = await readJsonFile<{ index: number; payload: string }>(path);
      expect(snapshot?.payload).toHaveLength(2_000);
      await writeFile(path, '{"torn":');
      expect(await throwingRejectionOf(readJsonFile(path))).toThrow();
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('seeds consistent plugin bootstrap metadata', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-plugin-seed-'));
    try {
      const globalConfig = join(root, 'xdg-config', 'opencode');
      await mkdir(globalConfig, { recursive: true });
      await writeOpenCodePluginSeed(globalConfig);
      await access(join(globalConfig, 'node_modules'));
      const pkg = JSON.parse(await readFile(join(globalConfig, 'package.json'), 'utf8'));
      const lock = JSON.parse(await readFile(join(globalConfig, 'package-lock.json'), 'utf8'));
      const declared = Object.keys(pkg.dependencies ?? {});
      const locked = Object.keys(lock.packages?.['']?.dependencies ?? {});
      expect(declared).toContain('@opencode-ai/plugin');
      expect(locked).toEqual(expect.arrayContaining(declared));
      expect(pkg.dependencies['@opencode-ai/plugin']).toBe(OPENCODE_VERSION);
      for (const [name, contents] of Object.entries(OPENCODE_PLUGIN_SEED_FILES)) {
        expect(await readFile(join(globalConfig, name), 'utf8')).toBe(contents);
      }
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('seeds the pinned real ripgrep helper for hermetic OpenCode tools', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-ripgrep-seed-'));
    try {
      const bin = join(root, 'bin');
      await mkdir(bin, { recursive: true });
      await writeOpenCodeRipgrepSeed(bin);
      const binary = join(bin, 'rg');
      expect((await stat(binary)).mode & 0o111).not.toBe(0);
      const child = Bun.spawn([binary, '--version'], {
        stdin: 'ignore',
        stdout: 'pipe',
        stderr: 'pipe',
      });
      const [exitCode, stdout] = await Promise.all([
        child.exited,
        new Response(child.stdout).text(),
      ]);
      expect(exitCode).toBe(0);
      expect(stdout.startsWith(`ripgrep ${OPENCODE_RIPGREP_VERSION} `)).toBe(true);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('includes the default live model in the pinned OpenCode catalog', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-opencode-model-catalog-'));
    try {
      const directories = {
        config: join(root, 'config'),
        data: join(root, 'data'),
        state: join(root, 'state'),
        cache: join(root, 'cache'),
        temp: join(root, 'temp'),
      };
      await Promise.all(Object.values(directories).map((directory) =>
        mkdir(directory, { recursive: true })));
      const child = Bun.spawn([
        OPENCODE_BINARY,
        'models',
        'deepseek',
      ], {
        cwd: root,
        env: {
          HOME: root,
          XDG_CONFIG_HOME: directories.config,
          XDG_DATA_HOME: directories.data,
          XDG_STATE_HOME: directories.state,
          XDG_CACHE_HOME: directories.cache,
          TMPDIR: directories.temp,
          DEEPSEEK_API_KEY: 'test-key',
          OPENCODE_AUTH_CONTENT: '{}',
          OPENCODE_CONFIG_CONTENT: JSON.stringify({ enabled_providers: ['deepseek'] }),
          OPENCODE_DISABLE_MODELS_FETCH: '1',
          OPENCODE_DISABLE_DEFAULT_PLUGINS: '1',
          OPENCODE_DISABLE_PROJECT_CONFIG: '1',
          PATH: process.env.PATH ?? '',
        },
        stdin: 'ignore',
        stdout: 'pipe',
        stderr: 'pipe',
      });
      const [exitCode, stdout, stderr] = await Promise.all([
        child.exited,
        new Response(child.stdout).text(),
        new Response(child.stderr).text(),
      ]);
      if (exitCode !== 0) {
        throw new Error(`Pinned OpenCode model inventory failed: ${stderr.trim()}`);
      }
      expect(stdout.split('\n').map((line) => line.trim()))
        .toContain(DEFAULT_LIVE_OPENCODE_MODEL);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('refuses the scripted OpenCode tier off Linux and verifies pinned versions hermetically', async () => {
    expect(() => assertScriptedOpenCodePlatform('linux')).not.toThrow();
    expect(() => assertScriptedOpenCodePlatform('darwin')).toThrow('require Linux');

    const root = await mkdtemp(join(tmpdir(), 'garcon-version-check-'));
    try {
      const good = join(root, 'good-opencode');
      await writeFile(good, `#!/bin/sh\necho ${OPENCODE_VERSION}\n`, { mode: 0o755 });
      expect(await verifyPinnedBinaryVersion({ binary: good, env: {} })).toBe(OPENCODE_VERSION);

      const bad = join(root, 'bad-opencode');
      await writeFile(bad, '#!/bin/sh\necho 0.0.0\n', { mode: 0o755 });
      expect(await throwingRejectionOf(verifyPinnedBinaryVersion({ binary: bad, env: {} }))).toThrow(OPENCODE_VERSION);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('recognizes backend readiness when one line spans stream chunks', async () => {
    const encoder = new TextEncoder();
    const stdout = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(encoder.encode('opencode server listen'));
        controller.enqueue(encoder.encode('ing on http://127.0.0.1:43123\n'));
        controller.close();
      },
    });
    const backend = {
      stdout,
      exited: new Promise<number>(() => undefined),
    } satisfies BackendReadinessProcess;

    expect(await waitForBackendReady(backend)).toBe('http://127.0.0.1:43123');
  });

  test('does not spawn a provider when shutdown lands inside startup', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-opencode-supervisor-race-'));
    const stateDir = join(root, 'state');
    const verification = join(root, 'verification.json');
    const binary = join(root, 'fake-opencode');
    const spawnMarker = join(root, 'provider-spawned');
    const startGate = join(root, 'start-gate');
    const supervisorModule = fileURLToPath(
      new URL('../../support/opencode-process-supervisor.ts', import.meta.url),
    );
    await mkdir(stateDir, { recursive: true });
    await writeFile(binary, [
      '#!/bin/sh',
      `printf started > ${JSON.stringify(spawnMarker)}`,
      'exit 0',
      '',
    ].join('\n'), { mode: 0o755 });
    await writeJsonAtomic(verification, { binary, version: OPENCODE_VERSION });

    const supervisor = Bun.spawn([
      process.execPath,
      supervisorModule,
      'serve',
      '--hostname=127.0.0.1',
      '--port=43124',
    ], {
      env: {
        PATH: process.env.PATH ?? '/usr/bin:/bin',
        GARCON_TEST_OPENCODE_REAL_BINARY: binary,
        GARCON_TEST_OPENCODE_VERIFICATION: verification,
        GARCON_TEST_OPENCODE_PROCESS_STATE: stateDir,
        GARCON_TEST_OPENCODE_START_GATE: startGate,
      },
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'pipe',
    });
    const supervisorStartTimeTicks = linuxProcessStartTimeTicks(supervisor.pid);
    if (!supervisorStartTimeTicks) {
      supervisor.kill('SIGKILL');
      await supervisor.exited;
      await rm(root, { recursive: true, force: true });
      throw new Error('Could not establish the test supervisor process identity.');
    }
    try {
      const deadline = Date.now() + 5_000;
      let statePath = '';
      while (Date.now() < deadline) {
        const entries = await readdir(stateDir);
        const stateEntry = entries.find((entry) =>
          entry.startsWith('wrapper-') && entry.endsWith('.json'));
        if (stateEntry) {
          statePath = join(stateDir, stateEntry);
          break;
        }
        await Bun.sleep(10);
      }
      expect(statePath).not.toBe('');

      supervisor.kill('SIGTERM');
      const exitCode = await Promise.race([
        supervisor.exited,
        Bun.sleep(5_000).then(() => -1),
      ]);
      expect(exitCode).toBe(0);
      expect(await rejectionOf(access(spawnMarker))).toMatchObject({ code: 'ENOENT' });
      const state = await readJsonFile<OpenCodeProcessState>(statePath);
      expect(state).toMatchObject({ status: 'stopped', providerPid: 0, reason: 'signal' });
    } finally {
      if (processIdentityAlive(
        supervisor.pid,
        supervisorStartTimeTicks,
      )) {
        supervisor.kill('SIGKILL');
        await supervisor.exited;
      }
      await rm(root, { recursive: true, force: true });
    }
  });

  test('rejects a live PID when its Linux start identity differs', () => {
    const startTimeTicks = linuxProcessStartTimeTicks(process.pid);
    expect(startTimeTicks).not.toBeNull();
    expect(processIdentityAlive(process.pid, startTimeTicks)).toBe(true);
    expect(processIdentityAlive(process.pid, `${startTimeTicks}-reused`)).toBe(false);
  });

  test('observes saved bytes without mistaking a truncate for the write', async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-file-write-observation-'));
    const file = join(root, 'file.txt');
    const cancel = new AbortController();
    try {
      await writeFile(file, 'original');
      const truncated = Promise.withResolvers<void>();
      const observed = observePending(waitForFileText(file, text => {
        if (text === '') truncated.resolve();
        return text === 'complete';
      }, cancel.signal));
      const writer = await open(file, 'w');
      try {
        await withTimeout(truncated.promise, 2_000, () => 'File observer did not read the truncated file');
        expect(observed.settled).toBe(false);
        await writer.writeFile('complete');
      } finally { await writer.close(); }
      expect(await withTimeout(observed.result, 2_000, () => 'File observer did not read the completed write')).toBe('complete');
    } finally {
      cancel.abort();
      await rm(root, { force: true, recursive: true });
    }
  });

  test('holds new link proxy connections unanswered until they are released', async () => {
    const accepted: Socket[] = [];
    const target = createServer(socket => {
      accepted.push(socket);
      socket.on('data', chunk => socket.write(chunk));
    });
    await new Promise<void>(resolve => target.listen(0, '127.0.0.1', resolve));
    const proxy = await tcpLinkProxy(new URL(`ws://127.0.0.1:${(target.address() as AddressInfo).port}/`));
    const held = proxy.holdConnections();
    const client = connect(Number(new URL(proxy.url).port), '127.0.0.1');
    try {
      await new Promise<void>(resolve => client.once('connect', resolve));
      client.write('held bytes');
      await withTimeout(held, 5_000, () => 'Proxy did not hold the connection');
      expect(proxy.heldConnections).toBe(1);
      expect(proxy.connections).toBe(0);
      expect(accepted).toHaveLength(0);
      const echoed = new Promise<string>(resolve => client.once('data', chunk => resolve(chunk.toString())));
      proxy.releaseConnections();
      expect(await withTimeout(echoed, 5_000, () => 'released connection echo')).toBe('held bytes');
      expect(proxy.heldConnections).toBe(0);
      expect(proxy.connections).toBe(1);
      expect(accepted).toHaveLength(1);

      const nextHeld = proxy.holdConnections();
      const next = connect(Number(new URL(proxy.url).port), '127.0.0.1');
      const closed = new Promise<void>(resolve => next.once('close', () => resolve()));
      try {
        await withTimeout(nextHeld, 5_000, () => 'Proxy did not hold the next connection');
        expect(proxy.heldConnections).toBe(1);
        proxy.disconnect();
        proxy.releaseConnections();
        await withTimeout(closed, 5_000, () => 'Held client did not disconnect');
        expect(proxy.heldConnections).toBe(0);
        expect(proxy.connections).toBe(1);
      } finally { next.destroy(); }
    } finally {
      client.destroy();
      await proxy.close();
      await new Promise<void>(resolve => target.close(() => resolve()));
    }
  });

  test('keeps counting a held proxy direction after a heartbeat-sized first chunk', async () => {
    await withProxiedConnection(async ({ client, path, delivered }) => {
      const before = path.received.toTarget;
      path.hold();
      const heartbeat = Buffer.alloc(20, 0x89);
      const payload = Buffer.alloc(4096, 0x61);
      client.write(heartbeat);
      await path.waitForBytes('toTarget', before + heartbeat.length);
      client.write(payload);
      await path.waitForBytes('toTarget', before + heartbeat.length + payload.length);
      expect(delivered()).toHaveLength(0);
      path.restore();
      expect(await delivered.atLeast(heartbeat.length + payload.length)).toEqual(Buffer.concat([heartbeat, payload]));
    });
  });

  test('bounds what a held proxy direction reads, so its sender meets backpressure', async () => {
    await withProxiedConnection(async ({ client, peer, path, delivered, returned }) => {
      const before = path.received.toTarget;
      path.hold('toTarget');
      const payload = Buffer.alloc(32 * 1024 * 1024);
      for (let index = 0; index < payload.length; index += 4) payload.writeUInt32BE(index, index);
      client.write(payload);
      await path.waitForBytes('toTarget', before + HELD_BUFFER_BYTES);

      const reverse = Buffer.alloc(8 * 1024 * 1024, 0x62);
      peer.write(reverse);
      expect((await returned.atLeast(reverse.length)).equals(reverse)).toBe(true);
      expect(path.received.toTarget - before).toBeLessThan(2 * HELD_BUFFER_BYTES);
      expect(delivered()).toHaveLength(0);
      path.restore();
      expect((await delivered.atLeast(payload.length)).equals(payload)).toBe(true);
    });
  });

  test('blackholing a held proxy direction discards queued bytes before restore', async () => {
    await withProxiedConnection(async ({ client, path, delivered }) => {
      const held = Buffer.from('held bytes');
      path.hold('toTarget');
      client.write(held);
      await path.waitForBytes('toTarget', held.length);
      path.blackhole();
      path.restore();

      const live = Buffer.from('live bytes');
      client.write(live);
      expect(await delivered.atLeast(live.length)).toEqual(live);
    });
  });

  test('blackholing a saturated held proxy direction resumes counting without forwarding', async () => {
    await withProxiedConnection(async ({ client, path, delivered }) => {
      const payload = Buffer.alloc(4 * HELD_BUFFER_BYTES, 0x61);
      path.hold('toTarget');
      client.write(payload);
      await path.waitForBytes('toTarget', HELD_BUFFER_BYTES);
      path.blackhole();
      await path.waitForBytes('toTarget', payload.length);
      expect(delivered()).toHaveLength(0);
    });
  }, 15_000);

  test('switching the held proxy direction flushes only the newly unheld direction', async () => {
    await withProxiedConnection(async ({ client, peer, path, delivered, returned }) => {
      const outbound = Buffer.alloc(HELD_BUFFER_BYTES, 0x61);
      path.hold('toTarget');
      client.write(outbound);
      await path.waitForBytes('toTarget', outbound.length);

      const inbound = Buffer.from('held reverse bytes');
      path.hold('fromTarget');
      peer.write(inbound);
      await path.waitForBytes('fromTarget', inbound.length);
      expect((await delivered.atLeast(outbound.length)).equals(outbound)).toBe(true);
      expect(returned()).toHaveLength(0);
      path.restore();
      expect(await returned.atLeast(inbound.length)).toEqual(inbound);
    });
  }, 15_000);

  test('settles deferred values only once', async () => {
    const deferred = new Deferred<string>();
    expect(deferred.resolve('first')).toBe(true);
    expect(deferred.resolve('second')).toBe(false);
    expect(deferred.reject(new Error('ignored'))).toBe(false);
    expect(await deferred.promise).toBe('first');
  });

  test('retains only the newest bounded log entries', () => {
    const log = new BoundedLog<number>(2);
    log.push(1);
    log.push(2);
    log.push(3);
    expect(log.values()).toEqual([2, 3]);
  });

  test('labels log timestamps with when their final chunk is received', async () => {
    const encoder = new TextEncoder();
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(encoder.encode('first\nsec'));
        controller.enqueue(encoder.encode('ond\nunterminated'));
        controller.close();
      },
    });
    const now = spyOn(Date, 'now').mockReturnValueOnce(1000).mockReturnValueOnce(2000);
    const lines: ProcessLogLine[] = [];
    try {
      await pumpLines(stream, 'stderr', () => {}, (text, receivedAt) => lines.push({ text, receivedAt }));
    } finally {
      now.mockRestore();
    }
    expect(formatProcessLogs(lines)).toEqual([
      '[recv 1970-01-01T00:00:01.000Z] [stderr] first',
      '[recv 1970-01-01T00:00:02.000Z] [stderr] second',
      '[recv 1970-01-01T00:00:02.000Z] [stderr] unterminated',
    ]);
  });

  test('keeps reusable listen ports out of the kernel ephemeral range', async () => {
    const [ephemeralFloor] = (await readFile('/proc/sys/net/ipv4/ip_local_port_range', 'utf8'))
      .trim().split(/\s+/).map(Number);
    const port = await reusableListenPort();
    expect(port).toBeGreaterThanOrEqual(1024);
    expect(port).toBeLessThan(ephemeralFloor!);
  });

  test('matches the pinned Codex rollout filename contract', () => {
    const threadId = 'ec12a984-cbd3-4b3b-9203-9377c3ec665e';
    const fileName = createCodexRolloutFileName(threadId, new Date('2026-07-24T11:26:22.999Z'));

    expect(fileName).toBe(`rollout-2026-07-24T11-26-22-${threadId}.jsonl`);
    expect(parseCodexRolloutFileName(fileName)).toMatchObject({ threadId });
    expect(parseCodexRolloutFileName(`${threadId}.jsonl`)).toBeNull();
    expect(parseCodexRolloutFileName(`rollout-invalid-${threadId}.jsonl`)).toBeNull();
    expect(parseCodexRolloutFileName('rollout-2026-07-24T11-26-22-not-a-uuid.jsonl')).toBeNull();
    expect(parseCodexRolloutFileName(`rollout-2026-02-30T11-26-22-${threadId}.jsonl`)).toBeNull();
  });

  test('forces a stuck Lightpanda process down without failing the scenario', async () => {
    const exited = new Deferred<number>();
    const signals: Array<'SIGTERM' | 'SIGKILL'> = [];
    const child = {
      exited: exited.promise,
      kill(signal) {
        signals.push(signal);
        if (signal === 'SIGKILL') exited.resolve(137);
      },
    } satisfies LightpandaStopChild;

    await stopLightpandaChild(child, () => '(test logs)', 1);

    expect(signals).toEqual(['SIGTERM', 'SIGKILL']);
  });

  test('confirms a Lightpanda action with a lost reply without dispatching it twice', async () => {
    const lostReply = new ProtocolError();
    lostReply.originalMessage = 'Promise was collected';
    const calls: string[] = [];
    const act = async () => {
      calls.push('act');
      throw lostReply;
    };
    await performLightpandaAction(act, async () => calls.push('confirm'));
    expect(calls).toEqual(['act', 'confirm']);

    const missing = new Error('Expected menu did not open');
    const error = await rejectionOf(performLightpandaAction(act, () => Promise.reject(missing)));
    expect(error).toBe(missing);
  });

  test('propagates other Lightpanda action errors without confirming', async () => {
    const originalMessage = 'Promise was collected';
    const pageError = Object.assign(new Error(originalMessage), { originalMessage });
    const nearMatch = new ProtocolError();
    nearMatch.originalMessage = `${originalMessage}.`;
    for (const failure of [pageError, nearMatch]) {
      const confirm = mock(async () => {});
      const error = await rejectionOf(performLightpandaAction(() => Promise.reject(failure), confirm));
      expect(error).toBe(failure);
      expect(confirm).not.toHaveBeenCalled();
    }
  });

  test('serves models and deterministic streaming echoes', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      const models = await fetch(`${fake.baseUrl}/v1/models`, {
        headers: fakeOpenAiRequestHeaders(),
      }).then((response) => response.json());
      expect(models).toMatchObject({ data: [{ id: 'integration-echo' }] });

      const response = await fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-echo',
          messages: [{ role: 'user', content: 'hello' }],
          stream: true,
        }),
      });
      expect(response.status).toBe(200);
      const text = await response.text();
      expect(text).toContain('echo:');
      expect(text).toContain('hello');
      expect(text).toContain('data: [DONE]');
      expect(fake.requests()).toHaveLength(1);
      expect(fake.requests()[0].lastUserText).toBe('hello');
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('serves strict OpenAI Responses streaming echoes', async () => {
    const fake = FakeOpenAiResponsesServer.start({ defaultDelayMs: 0 });
    try {
      const models = await fetch(`${fake.baseUrl}/v1/models`, {
        headers: fakeOpenAiRequestHeaders(),
      }).then((response) => response.json());
      expect(models).toMatchObject({ data: [{ id: 'integration-responses-echo' }] });

      const response = await fetch(`${fake.baseUrl}/v1/responses`, {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-responses-echo',
          input: [{ role: 'user', content: 'hello' }],
          stream: true,
          store: false,
          reasoning: { effort: 'high' },
        }),
      });
      expect(response.status).toBe(200);
      const text = await response.text();
      expect(text).toContain('response.reasoning_summary_text.delta');
      expect(text).toContain('response.output_text.delta');
      expect(text).toContain('response.completed');
      expect(fake.requests()[0].body).toMatchObject({
        stream: true,
        store: false,
        reasoning: { effort: 'high' },
      });
      expect(fake.requests()[0].lastUserText).toBe('hello');
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('retains and expires stateful OpenAI Responses checkpoints', async () => {
    const fake = FakeOpenAiResponsesServer.start({ defaultDelayMs: 0 });
    const post = (input: string, previousResponseId: string | null) => fetch(
      `${fake.baseUrl}/v1/responses`,
      {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-responses-echo',
          input: [{ role: 'user', content: input }],
          previous_response_id: previousResponseId,
          stream: true,
          store: true,
        }),
      },
    );
    try {
      const first = await post('first', null);
      expect(first.status).toBe(200);
      const firstText = await first.text();
      const firstId = fake.requests()[0].responseId;
      expect(firstText).toContain(firstId);

      const second = await post('second', firstId);
      expect(second.status).toBe(200);
      await second.text();
      const secondId = fake.requests()[1].responseId;
      expect(fake.expireResponse(secondId)).toBe(true);

      const expired = await post('third', secondId);
      expect(expired.status).toBe(404);
      expect(await expired.json()).toMatchObject({
        error: {
          code: 'previous_response_not_found',
          param: 'previous_response_id',
        },
      });
      expect(fake.diagnosticRequests()).toMatchObject([
        { store: true, previousResponseId: null },
        { store: true, previousResponseId: firstId },
        { store: true, previousResponseId: secondId },
      ]);
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('projects ordered Claude user text and cursor-relative requests', async () => {
    const fake = FakeClaudeModel.start();
    try {
      fake.scriptTurn([]);
      const cursor = fake.markRequests();
      const response = await fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST',
        body: JSON.stringify({
          model: 'scripted',
          messages: [
            { role: 'user', content: 'first' },
            { role: 'assistant', content: 'reply' },
            {
              role: 'user',
              content: [
                { type: 'text', text: 'second' },
                { type: 'text', text: 'third' },
              ],
            },
          ],
        }),
      });
      await response.text();

      expect(fake.requestsSince(cursor)).toHaveLength(1);
      expect(fake.requestsSince(cursor)[0]).toMatchObject({
        userTexts: ['first', 'second\nthird'],
        lastUserText: 'second\nthird',
      });
      fake.assertSettled();
    } finally {
      fake.stop();
    }
  });

  test('answers Claude context-usage probes without consuming scripted turns', async () => {
    const fake = FakeClaudeModel.start();
    try {
      fake.scriptTurn([]);
      const body = { model: 'scripted', messages: [{ role: 'user', content: 'synthetic probe' }] };
      const count = await fetch(`${fake.baseUrl}/v1/messages/count_tokens`, {
        method: 'POST', body: JSON.stringify(body),
      });
      expect(await count.json()).toEqual({ input_tokens: 100 });
      const completion = await fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST', body: JSON.stringify({ ...body, max_tokens: 1 }),
      });
      expect(await completion.json()).toMatchObject({
        type: 'message', stop_reason: 'max_tokens', usage: { input_tokens: 100, output_tokens: 1 },
      });
      expect(fake.requests()).toHaveLength(0);
      expect(fake.otherRequests()).toEqual(['POST /v1/messages/count_tokens', 'POST /v1/messages (token count)']);
      const streamed = await fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST', body: JSON.stringify({ ...body, max_tokens: 1, stream: true }),
      });
      expect(await streamed.text()).toContain('message_stop');
      expect(fake.requests()).toHaveLength(1);
      fake.assertSettled();
    } finally {
      fake.stop();
    }
  });

  test('projects ordered Codex user text and cursor-relative requests', async () => {
    const fake = FakeCodexModel.start();
    try {
      fake.scriptTurn([]);
      const cursor = fake.markRequests();
      const response = await fetch(fake.responsesUrl, {
        method: 'POST',
        body: JSON.stringify({
          model: 'scripted',
          input: [
            { type: 'message', role: 'user', content: 'first' },
            { type: 'message', role: 'assistant', content: 'reply' },
            {
              type: 'message',
              role: 'user',
              content: [
                { type: 'input_text', text: 'second' },
                { type: 'input_text', text: 'third' },
              ],
            },
          ],
        }),
      });
      await response.text();

      expect(fake.requestsSince(cursor)).toHaveLength(1);
      expect(fake.requestsSince(cursor)[0]).toMatchObject({
        userTexts: ['first', 'second\nthird'],
        lastUserText: 'second\nthird',
      });
      fake.assertSettled();
    } finally {
      fake.stop();
    }
  });

  test('keeps ordered Codex turns ahead of later routed turns', async () => {
    const fake = FakeCodexModel.start();
    try {
      fake.scriptTurn([codexAssistantMessage('ordered response')]);
      fake.scriptTurnMatching(
        'later routed response',
        (request) => request.lastUserText === 'matching request',
        [codexAssistantMessage('routed response')],
      );
      const request = () => fetch(fake.responsesUrl, {
        method: 'POST',
        body: JSON.stringify({
          model: 'scripted',
          input: [{ type: 'message', role: 'user', content: 'matching request' }],
        }),
      }).then((response) => response.text());

      const first = await request();
      expect(first).toContain('ordered response');
      expect(first).not.toContain('routed response');
      const second = await request();
      expect(second).toContain('routed response');
      fake.assertSettled();
    } finally {
      fake.stop();
    }
  });

  test.each(['sync', 'async'])('contains %s Codex script failures with bounded diagnostics', async (kind) => {
    const fake = FakeCodexModel.start();
    try {
      const failure = new Error('Synthetic script failure');
      fake.scriptTurn(kind === 'sync'
        ? () => { throw failure; }
        : async () => { throw failure; });
      const response = await fetch(fake.responsesUrl, {
        method: 'POST',
        body: JSON.stringify({
          model: 'scripted',
          instructions: 'Excluded synthetic instructions',
          client_metadata: { thread_id: 'synthetic-thread', turn_id: 'synthetic-turn' },
          input: [
            { type: 'message', role: 'user', content: 'Excluded prefix' + 'x'.repeat(1_100) },
            { type: 'function_call_output', call_id: 'synthetic-gate', output: 'exit 23\n' + 'y'.repeat(1_100) },
          ],
        }),
      });
      expect(response.status).toBe(400);
      const body = await response.json();
      const issue = fake.issues()[0]!;
      expect(body.error).toEqual({ type: 'invalid_request_error', message: issue });
      expect(issue).toContain('Synthetic script failure');
      expect(issue).toContain('synthetic-thread');
      expect(issue).toContain('synthetic-turn');
      expect(issue).toContain('synthetic-gate');
      expect(issue).toContain('exit 23');
      expect(issue).not.toContain('Excluded');
      expect(issue.length).toBeLessThan(3_000);
      expect(() => fake.assertSettled()).toThrow('Synthetic script failure');
      fake.reset();
      fake.assertSettled();
    } finally {
      fake.stop();
    }
  });

  test('holds and explicitly releases a matched request', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      const held = fake.holdNext({ lastUserText: 'held' });
      const responsePromise = fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-echo',
          messages: [{ role: 'user', content: 'held' }],
          stream: true,
        }),
      });
      expect((await held.received).lastUserText).toBe('held');
      held.releaseText('released');
      const body = await (await responsePromise).text();
      const streamed = body
        .split('\n')
        .filter((line) => line.startsWith('data: {'))
        .map((line) => JSON.parse(line.slice(6)) as { choices: Array<{ delta: { content: string } }> })
        .map((event) => event.choices[0].delta.content)
        .join('');
      expect(streamed).toBe('released');
    } finally {
      fake.stop();
    }
  });

  test('models truncation as valid SSE that closes before the completion sentinel', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      fake.truncateNextStream({ lastUserText: 'truncate' });
      const response = await fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-echo',
          messages: [{ role: 'user', content: 'truncate' }],
          stream: true,
        }),
      });
      const body = await response.text();
      const data = body
        .split('\n')
        .find((line) => line.startsWith('data: {'));

      expect(data).toBeString();
      expect(() => JSON.parse(data!.slice(6))).not.toThrow();
      expect(body).toContain('partial');
      expect(body).not.toContain('[DONE]');
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('records unsupported requests as protocol violations', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      const response = await fetch(`${fake.baseUrl}/unexpected`);
      expect(response.status).toBe(400);
      expect(fake.protocolViolations()).toHaveLength(1);
      expect(() => fake.assertNoProtocolViolations()).toThrow('protocol violations');
    } finally {
      fake.stop();
    }
  });

  test('does not report an interrupted upload as malformed JSON', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    const entered = new Deferred<Request>();
    const settled = new Deferred<void>();
    const readJson = Request.prototype.json;
    const reading = spyOn(Request.prototype, 'json').mockImplementation(function (this: Request) {
      entered.resolve(this);
      return readJson.call(this).finally(() => { settled.resolve(); });
    });
    const abort = new AbortController();
    try {
      const response = fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: fakeOpenAiRequestHeaders(),
        signal: abort.signal,
        body: new ReadableStream({
          start(controller) { controller.enqueue(new TextEncoder().encode('{"model":')); },
        }),
      }).catch((error) => error);
      const request = await withTimeout(entered.promise, 5_000, () => 'Body read did not start');
      abort.abort();
      await response;
      await withTimeout(settled.promise, 5_000, () => 'Body read did not settle');
      await new Promise<void>((resolve) => setImmediate(resolve));
      expect(request.signal.aborted).toBe(true);
      expect(fake.requests()).toHaveLength(0);
      fake.assertNoProtocolViolations();
    } finally {
      abort.abort();
      reading.mockRestore();
      fake.stop();
    }
  });

  test('still rejects a complete malformed JSON upload', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      const response = await fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST', headers: fakeOpenAiRequestHeaders(), body: '{"model":',
      });
      expect(response.status).toBe(400);
      expect(fake.protocolViolations()).toEqual(['Chat completion body is not valid JSON']);
    } finally {
      fake.stop();
    }
  });

  test('requires provider authentication and JSON media types', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      const missingAuth = await fetch(`${fake.baseUrl}/v1/models`);
      expect(missingAuth.status).toBe(400);
      const wrongMediaType = await fetch(`${fake.baseUrl}/v1/chat/completions`, {
        method: 'POST',
        headers: {
          authorization: fakeOpenAiRequestHeaders().authorization,
          'content-type': 'text/plain',
        },
        body: '{}',
      });
      expect(wrongMediaType.status).toBe(400);
      expect(fake.protocolViolations()).toHaveLength(2);
    } finally {
      fake.stop();
    }
  });

  test('keeps malformed WebSocket traffic sticky through reconnect and close', async () => {
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch(request, bunServer) {
        if (new URL(request.url).pathname === '/ws' && bunServer.upgrade(request)) return;
        return new Response('not found', { status: 404 });
      },
      websocket: {
        message(ws) {
          ws.send(JSON.stringify({ type: 'not-a-garcon-message' }));
        },
      },
    });
    let client: GarconTestClient | null = null;
    try {
      client = await GarconTestClient.connect(`http://${server.hostname}:${server.port}`);
      expect(await throwingRejectionOf(client.ping())).toThrow('Unknown or malformed WebSocket payload');
      expect(await throwingRejectionOf(client.reconnect())).toThrow('Unknown or malformed WebSocket payload');
      expect(await throwingRejectionOf(client.close())).toThrow('Unknown or malformed WebSocket payload');
    } finally {
      await client?.disconnect().catch(() => undefined);
      server.stop(true);
    }
  });

  test('retains a malformed frame already in flight during the close handshake', async () => {
    let socket: ControlledWebSocket | null = null;
    const client = await GarconTestClient.connect('http://garcon.test', {
      createWebSocket: () => {
        socket = new ControlledWebSocket();
        return socket;
      },
    });

    const close = client.close();
    socket!.receive(JSON.stringify({ type: 'not-a-garcon-message' }));
    socket!.finishClose();

    expect(await throwingRejectionOf(close)).toThrow('Unknown or malformed WebSocket payload');
  });

  test('fails a request the controller never answers with its method and path', async () => {
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch: () => new Promise<Response>(() => undefined),
    });
    let socket: ControlledWebSocket | null = null;
    const client = await GarconTestClient.connect(`http://${server.hostname}:${server.port}`, {
      createWebSocket: () => {
        socket = new ControlledWebSocket();
        return socket;
      },
      requestTimeoutMs: 50,
    });
    try {
      expect(await throwingRejectionOf(client.get('/api/v1/chats'))).toThrow('GET /api/v1/chats did not respond within 50 ms');
    } finally {
      const close = client.close();
      socket!.finishClose();
      await close;
      server.stop(true);
    }
  });

  test('records only HTTP metadata for credential-backed exchanges without changing responses', async () => {
    const secret = 'SYNTHETIC_PRIVATE_MODEL';
    const payload = { [secret]: 'synthetic private request', model: secret };
    const errorResponse = { success: false, error: secret, errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', retryable: true };
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(request) {
        switch (new URL(request.url).pathname) {
          case '/api/v1/chats/fork': return Response.json(errorResponse, { status: 409 });
          case '/api/v1/chats/fork-run': return Response.json({ ...errorResponse, errorCode: secret }, { status: 500 });
          default: return Response.json(await request.json());
        }
      },
    });
    let socket: ControlledWebSocket | null = null;
    const client = await GarconTestClient.connect(`http://127.0.0.1:${server.port}`, {
      createWebSocket: () => {
        socket = new ControlledWebSocket();
        return socket;
      },
      redactSensitiveDiagnostics: true,
    });
    try {
      expect(await client.post('/api/v1/chats', payload)).toEqual(payload);
      expect(await rejectionOf(client.post('/api/v1/chats/fork', payload))).toMatchObject({
        status: 409, body: errorResponse,
      });
      expect(await rejectionOf(client.post('/api/v1/chats/fork-run', payload))).toBeInstanceOf(GarconApiError);
      expect(client.exchanges()).toEqual([
        { method: 'POST', path: '/api/v1/chats', status: 200 },
        { method: 'POST', path: '/api/v1/chats/fork', status: 409, errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED' },
        { method: 'POST', path: '/api/v1/chats/fork-run', status: 500 },
      ]);
    } finally {
      const close = client.close();
      socket!.finishClose();
      await close;
      server.stop(true);
    }
  });

  test('resends a reviewed project move with the proposed permission confirmation', async () => {
    const confirmation = reviewedProjectMove();
    const patches: Record<string, unknown>[] = [];
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      async fetch(request) {
        const path = new URL(request.url).pathname;
        if (path === '/api/v1/chats/snapshot') return Response.json(reviewedChatSnapshot());
        if (path !== '/api/v1/chats/project-path') return new Response('not found', { status: 404 });
        const patch = await request.json() as Record<string, unknown>;
        patches.push(patch);
        return patch.permissionConfirmation === undefined
          ? Response.json({
            success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED', retryable: false,
            permissionReview: { confirmation, supportedModes: ['default', 'bypassPermissions'] },
          }, { status: 409 })
          : Response.json({
            success: true, chatId: REVIEWED_CHAT_ID, projectPath: '/work/destination',
            effectiveProjectKey: '/work/destination', previousProjectPath: '/work/project',
          });
      },
    });
    const client = await requestTestClient(server.url.origin);
    const move = (permissionConfirmation?: PermissionConfirmation) => client.updateProjectPath({
      chatId: REVIEWED_CHAT_ID, projectPath: '/work/destination', permissionConfirmation,
    });
    const expectations = {
      chatId: REVIEWED_CHAT_ID, projectPath: '/work/destination', expectedExecutorId: 'local',
      expectedAgentOwnershipEpoch: 'epoch-1', expectedProjectPath: '/work/project',
    };
    try {
      expect(await rejectionOf(move())).toMatchObject({
        status: 409, body: { success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED' },
      });
      expect(await acceptPermissionReview(move)).toMatchObject({ success: true, projectPath: '/work/destination' });
      expect(patches).toEqual([expectations, expectations, { ...expectations, permissionConfirmation: confirmation }]);
    } finally {
      await client.close();
      server.stop(true);
    }
  });

  test('only resends a command refused with a valid permission review', async () => {
    const confirmation = reviewedProjectMove();
    const required = new GarconApiError(409, {
      success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED', retryable: false,
      permissionReview: { confirmation, supportedModes: ['default', 'bypassPermissions'] },
    }, 'PATCH', '/api/v1/chats/project-path');
    const reviewed = mock(async (permissionConfirmation?: PermissionConfirmation) => {
      if (permissionConfirmation) return permissionConfirmation;
      throw required;
    });
    expect(await acceptPermissionReview(reviewed)).toEqual(confirmation);
    expect(reviewed.mock.calls).toEqual([[undefined], [confirmation]]);

    const unreviewed = mock(async () => 'accepted');
    expect(await acceptPermissionReview(unreviewed)).toBe('accepted');
    expect(unreviewed).toHaveBeenCalledTimes(1);

    const conflict = (body: Record<string, unknown>) =>
      new GarconApiError(409, body, 'PATCH', '/api/v1/chats/project-path');
    for (const [refusal, attempts] of [
      [new Error('Synthetic command failure'), 1],
      [conflict({ success: false, errorCode: 'STALE_CHAT_OWNERSHIP' }), 1],
      [conflict({ success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED' }), 1],
      [conflict({
        success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED',
        permissionReview: { confirmation, supportedModes: ['unknown'] },
      }), 1],
      [required, 2],
    ] as const) {
      const send = mock(async () => { throw refusal; });
      expect(await rejectionOf(acceptPermissionReview(send))).toBe(refusal);
      expect(send).toHaveBeenCalledTimes(attempts);
    }
  });

  test('captures a fork source without a model as an empty expected model', async () => {
    let snapshot = reviewedChatSnapshot();
    const server = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch: (request) => {
        if (new URL(request.url).pathname !== '/api/v1/chats/snapshot') {
          return new Response('not found', { status: 404 });
        }
        return Response.json(snapshot);
      },
    });
    const client = await requestTestClient(server.url.origin);
    try {
      expect(await client.captureForkSource(REVIEWED_CHAT_ID)).toEqual({
        agentId: 'claude', agentOwnershipEpoch: 'epoch-1', transcriptViewId: 'view-1', executorId: 'local',
        projectPath: '/work/project', permissionMode: 'bypassPermissions', model: '', apiProviderId: null,
        modelEndpointId: null, modelProtocol: null, providerRevision: null,
      });
      snapshot = reviewedChatSnapshot('unavailable');
      expect(await throwingRejectionOf(client.captureForkSource(REVIEWED_CHAT_ID)))
        .toThrow('Fork source is unavailable on the selected executor');
    } finally {
      await client.close();
      server.stop(true);
    }
  });

  test('redacts credential-backed event diagnostics without changing live events', async () => {
    const privateContent = 'private provider prompt and response';
    let socket: ControlledWebSocket | null = null;
    const client = await GarconTestClient.connect('http://garcon.test', {
      createWebSocket: () => {
        socket = new ControlledWebSocket();
        return socket;
      },
      redactSensitiveDiagnostics: true,
    });
    const received = client.waitForEvent(
      (event) => event.type === 'chat-messages',
      'redacted credential-backed event',
    );

    socket!.receive(JSON.stringify({
      type: 'chat-messages',
      chatId: 'private-chat',
      transcriptViewId: 'private-generation',
      messages: [{
        ordinal: 1,
        message: {
          type: 'assistant-message',
          timestamp: '2026-07-26T00:00:00.000Z',
          content: privateContent,
        },
      }],
      firstOrdinal: 1,
      lastOrdinal: 1,
      resendCandidates: [],
    }));

    const event = await received;
    expect(event.type).toBe('chat-messages');
    if (event.type !== 'chat-messages') throw new Error('Expected a chat messages event.');
    const message = event.messages[0]?.message;
    expect(message?.type).toBe('assistant-message');
    if (message?.type !== 'assistant-message') throw new Error('Expected an assistant message.');
    expect(message.content).toBe(privateContent);
    expect(client.describeEvents()).not.toContain(privateContent);
    expect(JSON.stringify(client.eventRecords())).not.toContain(privateContent);
    expect(client.describeEvents()).toContain('[REDACTED]');

    const close = client.close();
    socket!.finishClose();
    await close;
  });

  test('waits for a matching request strictly after the supplied cursor', async () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    const request = () => fetch(`${fake.baseUrl}/v1/chat/completions`, {
      method: 'POST',
      headers: fakeOpenAiRequestHeaders(),
      body: JSON.stringify({
        model: 'integration-echo',
        messages: [{ role: 'user', content: 'cursor' }],
        stream: true,
      }),
    }).then((response) => response.text());
    try {
      await request();
      const firstId = fake.requests()[0].id;
      const nextRequest = fake.waitForRequest({ lastUserText: 'cursor' }, { afterId: firstId });
      await request();
      expect((await nextRequest).id).toBeGreaterThan(firstId);
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('reports unused response plans during teardown validation', () => {
    const fake = FakeOpenAiServer.start({ defaultDelayMs: 0 });
    try {
      fake.failNextHttp({ lastUserText: 'never-sent' }, 500, 'unused');
      expect(() => fake.assertNoProtocolViolations()).toThrow('Unused fake-provider response plans');
    } finally {
      fake.stop();
    }
  });

  test('serves Anthropic models and complete named streaming events', async () => {
    const fake = FakeAnthropicServer.start({ defaultDelayMs: 0 });
    try {
      const modelsResponse = await fetch(`${fake.baseUrl}/v1/models?limit=1000&after_id=previous`, {
        headers: fakeAnthropicRequestHeaders(),
      });
      expect(modelsResponse.status).toBe(200);
      expect(await modelsResponse.json()).toEqual({
        data: [{
          type: 'model',
          id: 'integration-anthropic-echo',
          display_name: 'Integration Anthropic Echo',
          created_at: '2026-01-01T00:00:00Z',
        }],
        has_more: false,
        first_id: 'integration-anthropic-echo',
        last_id: 'integration-anthropic-echo',
      });

      const response = await fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST',
        headers: fakeAnthropicRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-anthropic-echo',
          max_tokens: 4096,
          messages: [{ role: 'user', content: 'hello' }],
          stream: true,
          output_config: { effort: 'high' },
        }),
      });
      expect(response.status).toBe(200);
      const text = await response.text();
      const names = text
        .split('\n')
        .filter((line) => line.startsWith('event: '))
        .map((line) => line.slice('event: '.length));
      expect(names).toEqual([
        'message_start',
        'content_block_start',
        'content_block_delta',
        'content_block_delta',
        'content_block_stop',
        'message_delta',
        'message_stop',
      ]);
      expect(text).toContain('echo:');
      expect(text).toContain('hello');
      expect(text).not.toContain('[DONE]');
      expect(fake.requests()[0].body).toMatchObject({
        model: 'integration-anthropic-echo',
        max_tokens: 4096,
        stream: true,
        output_config: { effort: 'high' },
      });
      expect(fake.requests()[0].lastUserText).toBe('hello');
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('serves non-streaming Anthropic Messages and normalizes omitted stream', async () => {
    const fake = FakeAnthropicServer.start({ defaultDelayMs: 0 });
    try {
      const response = await fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST',
        headers: fakeAnthropicRequestHeaders(),
        body: JSON.stringify({
          model: 'integration-anthropic-echo',
          max_tokens: 32,
          messages: [{
            role: 'user',
            content: [
              {
                type: 'image',
                source: { type: 'base64', media_type: 'image/png', data: 'abc123' },
              },
              {
                type: 'document',
                source: { type: 'base64', media_type: 'application/pdf', data: 'pdf123' },
                title: 'report.pdf',
              },
              { type: 'text', text: 'summarize' },
            ],
          }],
        }),
      });
      expect(response.status).toBe(200);
      const body = await response.json() as { content: Array<{ type: string; text: string }> };
      expect(body.content).toEqual([{ type: 'text', text: 'echo:summarize' }]);
      expect(fake.requests()[0].body.stream).toBe(false);
      expect(fake.requests()[0].lastUserText).toBe('summarize');
      expect(fake.diagnosticRequests()[0]).toMatchObject({
        stream: false,
        messageRoles: ['user'],
      });
      expect(fake.describeRequests()).not.toContain('abc123');
      expect(fake.describeRequests()).not.toContain('pdf123');
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('rejects malformed Anthropic headers, queries, and message bodies', async () => {
    const fake = FakeAnthropicServer.start({ defaultDelayMs: 0 });
    try {
      const validHeaders = fakeAnthropicRequestHeaders();
      const responses = await Promise.all([
        fetch(`${fake.baseUrl}/v1/models`),
        fetch(`${fake.baseUrl}/v1/models`, {
          headers: { ...validHeaders, 'anthropic-version': '2025-01-01' },
        }),
        fetch(`${fake.baseUrl}/v1/models?limit=invalid`, { headers: validHeaders }),
        fetch(`${fake.baseUrl}/v1/messages`, {
          method: 'POST',
          headers: { ...validHeaders, 'content-type': 'text/plain' },
          body: '{}',
        }),
        fetch(`${fake.baseUrl}/v1/messages`, {
          method: 'POST',
          headers: validHeaders,
          body: JSON.stringify({ model: '', max_tokens: 1, messages: [] }),
        }),
        fetch(`${fake.baseUrl}/v1/messages`, {
          method: 'POST',
          headers: validHeaders,
          body: JSON.stringify({
            model: 'integration-anthropic-echo',
            max_tokens: 0,
            messages: [{ role: 'user', content: 'invalid' }],
          }),
        }),
        fetch(`${fake.baseUrl}/v1/messages`, {
          method: 'POST',
          headers: validHeaders,
          body: JSON.stringify({
            model: 'integration-anthropic-echo',
            max_tokens: 1,
            messages: [{ role: 'system', content: 'invalid' }],
          }),
        }),
      ]);
      expect(responses.map((response) => response.status)).toEqual([
        400, 400, 400, 400, 400, 400, 400,
      ]);
      expect(fake.protocolViolations()).toHaveLength(7);
      expect(() => fake.assertNoProtocolViolations()).toThrow('Fake Anthropic protocol violations');
    } finally {
      fake.stop();
    }
  });

  test('holds, releases, truncates, and validates Anthropic response plans', async () => {
    const fake = FakeAnthropicServer.start({ defaultDelayMs: 0 });
    const request = (content: string) => fetch(`${fake.baseUrl}/v1/messages`, {
      method: 'POST',
      headers: fakeAnthropicRequestHeaders(),
      body: JSON.stringify({
        model: 'integration-anthropic-echo',
        max_tokens: 128,
        messages: [{ role: 'user', content }],
        stream: true,
      }),
    });
    try {
      const held = fake.holdNext({ lastUserText: 'held', stream: true });
      const heldResponse = request('held');
      expect((await held.received).lastUserText).toBe('held');
      expect(() => fake.assertNoProtocolViolations()).toThrow('remained unresolved');
      expect(held.releaseText('released')).toBe(true);
      const heldBody = await (await heldResponse).text();
      expect(anthropicStreamText(heldBody)).toBe('released');

      fake.truncateNextStream({ lastUserText: 'truncate' });
      const truncated = await (await request('truncate')).text();
      expect(anthropicStreamText(truncated)).toBe('partial');
      expect(truncated).not.toContain('event: message_stop');
      fake.assertNoProtocolViolations();

      fake.failNextHttp({ lastUserText: 'never-sent' }, 500, 'unused');
      expect(() => fake.assertNoProtocolViolations()).toThrow(
        'Unused fake Anthropic response plans',
      );
    } finally {
      fake.stop();
    }
  });

  test('tracks explicitly expected Anthropic hold aborts', async () => {
    const fake = FakeAnthropicServer.start({ defaultDelayMs: 0 });
    try {
      const held = fake.holdNext({ lastUserText: 'abort-anthropic' });
      const controller = new AbortController();
      const response = fetch(`${fake.baseUrl}/v1/messages`, {
        method: 'POST',
        headers: fakeAnthropicRequestHeaders(),
        signal: controller.signal,
        body: JSON.stringify({
          model: 'integration-anthropic-echo',
          max_tokens: 128,
          messages: [{ role: 'user', content: 'abort-anthropic' }],
          stream: true,
        }),
      }).catch((error) => error);
      await held.received;
      const aborted = held.expectAbort();
      controller.abort();
      expect((await aborted).lastUserText).toBe('abort-anthropic');
      expect(held.releaseText('late')).toBe(false);
      await response;
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('releases a held Gemini turn exactly once, only after the next scripted request', async () => {
    const model = FakeGeminiModel.start();
    const stream = (text: string, tools?: unknown[]) => fetch(
      `${model.baseUrl}/v1beta/models/fixture-model:streamGenerateContent?alt=sse`,
      {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-goog-api-key': FAKE_GEMINI_API_KEY },
        body: JSON.stringify({ contents: [{ role: 'user', parts: [{ text }] }], ...(tools ? { tools } : {}) }),
      },
    );
    try {
      const held = model.scriptHeldTurn([geminiText('held reply')]);
      model.scriptTurn([geminiText('next reply')]);
      let heldAnswered = false;
      const first = stream('first', []).then((response) => {
        heldAnswered = true;
        return response.text();
      });
      await held.requested;
      let releases = 0;
      const barrier = model.releaseAfterNextRequest({
        release: () => {
          releases += 1;
          held.release();
        },
      });

      expect(await (await stream('title')).text()).toContain('Scripted Title');
      expect(releases).toBe(0);
      expect(heldAnswered).toBe(false);

      const next = await stream('next', []);
      expect((await barrier).lastUserText).toBe('next');
      expect(releases).toBe(1);
      expect(await first).toContain('held reply');
      expect(await next.text()).toContain('next reply');
      expect(releases).toBe(1);
      model.assertSettled();
    } finally {
      model.stop();
    }
  });
});

describe('startup preferences observation', () => {
  const snapshot = (version: number): RemoteSettingsSnapshot => ({
    version, recentAgentSettings: [], features: DEFAULT_REMOTE_FEATURE_SETTINGS, ui: {}, uiEffective: {},
    paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
    pinnedChatIds: [], projectBasePath: '',
    executionDefaults: { global: { permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {} }, byAgent: {} },
    telegram: {
      botTokenAvailable: false, botUsername: null, botFirstName: null, recipientUsername: null,
      recipientDisplayName: null, recipientLinked: false, pendingLink: false, linkUrl: null,
    },
  });
  const publication = (count = 1) => ({
    count,
    detail: 'synthetic startup settings',
    matches: (ordered: readonly RemoteSettingsSnapshot[], before: RemoteSettingsSnapshot) =>
      ordered.every((value, index) => value.version === before.version + index + 1),
  });

  function armDrainDeadline(observer: StartupPreferencesObserver) {
    const schedule = spyOn(globalThis, 'setTimeout');
    try {
      const drained = observer.drain();
      const [expire, delay] = schedule.mock.calls[0] ?? [];
      if (!expire || delay !== 5_000) throw new Error('Expected the startup preferences drain deadline');
      return { drained, expire };
    } finally {
      schedule.mockRestore();
    }
  }

  test('accepts a matching frame delivered just before the drain deadline callback', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    await observer.observe('start', 1, async () => 'accepted', () => publication(), () => false);
    const { drained, expire } = armDrainDeadline(observer);
    observer.receive(snapshot(2));
    expire();
    await drained;
  });

  test('reports frames seen at the drain deadline, not during the diagnostic read', async () => {
    const diagnosticStarted = new Deferred<void>();
    const persisted = new Deferred<RemoteSettingsSnapshot>();
    let reads = 0;
    const observer = new StartupPreferencesObserver(1, async () => {
      if (++reads === 1) return snapshot(1);
      diagnosticStarted.resolve();
      return persisted.promise;
    }, JSON.stringify, new StartupPreferencesRevisions());
    await observer.observe('start', 1, async () => 'accepted', () => publication(), () => false);
    const { drained, expire } = armDrainDeadline(observer);
    const failure = throwingRejectionOf(drained);
    expire();
    await diagnosticStarted.promise;
    observer.receive(snapshot(2));
    persisted.resolve(snapshot(2));
    expect(await failure).toThrow(/timed out before publication.*"persistedVersion":2.*"seenRevisions":\[\]/);
  });

  test('still times out at the drain deadline when the revision has the wrong content', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    await observer.observe('start', 1, async () => 'accepted', () => ({ ...publication(), matches: () => false }), () => false);
    const { drained, expire } = armDrainDeadline(observer);
    observer.receive(snapshot(2));
    expire();
    expect(await throwingRejectionOf(drained)).toThrow(/timed out before publication.*"seenRevisions":\[2\]/);
  });

  test('drains the client at restart, disconnect, and teardown while its receipt is held', async () => {
    const suite = fileURLToPath(new URL('../../support/startup-preferences-cutoffs.suite.ts', import.meta.url));
    const child = Bun.spawn([process.execPath, 'test', '--max-concurrency=1', suite], {
      stdout: 'pipe', stderr: 'pipe',
    });
    const [status, stdout, stderr] = await Promise.all([
      child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
    ]);
    expect(status, stdout + stderr).toBe(0);
    expect(stderr).toContain('5 pass');
  }, 120_000);

  test('records a frame received while the acceptance reply is still in flight', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    const acceptance = new Deferred<string>();
    const sent = new Deferred<void>();
    const running = observer.observe('start', 1, () => {
      sent.resolve();
      return acceptance.promise;
    }, () => publication(), () => false);
    await sent.promise;
    observer.receive(snapshot(2));
    const closing = observer.prepareClose();
    expect(closing).toBeDefined();
    acceptance.resolve('accepted');
    expect(await running).toBe('accepted');
    await closing;
  });

  test('returns acceptance before publication and waits for each revision of a batch', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    expect(await observer.observe('batch', 2, async () => 'accepted', () => publication(2), () => false)).toBe('accepted');
    const closing = observer.prepareClose();
    observer.receive(snapshot(3));
    observer.receive(snapshot(3));
    expect(observer.prepareClose()).toBe(closing);
    observer.receive(snapshot(2));
    await closing;
  });

  test('does not expect a revision after refusal or duplicate acceptance', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    const refused = new Error('refused');
    expect(await throwingRejectionOf(observer.observe('refusal', 1, async () => { throw refused; },
      () => publication(), error => error === refused))).toThrow('refused');
    expect(await observer.observe('duplicate', 1, async () => 'duplicate', () => null, () => false)).toBe('duplicate');
    expect(observer.prepareClose()).toBeUndefined();
  });

  test('reports a missing committed revision when its own socket closes', async () => {
    let persisted = snapshot(1);
    const revisions = new StartupPreferencesRevisions();
    const old = new StartupPreferencesObserver(1, async () => persisted, JSON.stringify, revisions);
    const replacement = new StartupPreferencesObserver(2, async () => persisted, JSON.stringify, revisions);
    await old.observe('start', 1, async () => 'accepted', () => publication(), () => false);
    persisted = snapshot(2);
    replacement.receive(persisted);
    old.closed();
    const closing = old.prepareClose();
    if (!closing) throw new Error('Expected a pending startup preferences drain');
    expect(await throwingRejectionOf(closing)).toThrow(/generation 1.*persistedVersion":2.*publication not observed/);
  });

  test('diagnoses an advisory write that never advanced the revision', async () => {
    const observer = new StartupPreferencesObserver(1, async () => snapshot(1), JSON.stringify, new StartupPreferencesRevisions());
    await observer.observe('start', 1, async () => 'accepted', () => publication(), () => false);
    observer.closed();
    const closing = observer.prepareClose();
    if (!closing) throw new Error('Expected a pending startup preferences drain');
    expect(await throwingRejectionOf(closing)).toThrow('advisory write did not advance revision');
  });

  test('disjoint revision reservations can complete in reverse publication order', async () => {
    let version = 1;
    const revisions = new StartupPreferencesRevisions();
    const first = new StartupPreferencesObserver(1, async () => snapshot(version), JSON.stringify, revisions);
    const second = new StartupPreferencesObserver(2, async () => snapshot(version), JSON.stringify, revisions);
    const acceptAndWrite = async () => ++version;
    expect(await first.observe('first', 1, acceptAndWrite, () => publication(), () => false)).toBe(2);
    expect(await second.observe('second', 1, acceptAndWrite, () => publication(), () => false)).toBe(3);
    const firstDrained = new Deferred<void>();
    const firstClosing = first.prepareClose()?.then(() => { firstDrained.resolve(); });
    const secondClosing = second.prepareClose();
    expect(firstClosing).toBeDefined();
    expect(secondClosing).toBeDefined();
    first.receive(snapshot(3));
    second.receive(snapshot(3));
    await secondClosing;
    expect(firstDrained.settled).toBe(false);
    second.receive(snapshot(2));
    first.receive(snapshot(2));
    await firstClosing;
  });

  test('distinguishes admission refusals from transport and ambiguous HTTP outcomes', async () => {
    const apiError = (status: number) => new GarconApiError(status, { errorCode: 'INTERNAL_ERROR' }, 'POST', '/api/v1/chats/start');
    expect(isDefiniteStartRefusal(apiError(422))).toBe(true);
    expect(isDefiniteStartRefusal(apiError(408))).toBe(false);
    expect(isDefiniteStartRefusal(apiError(500))).toBe(false);
    expect(isDefiniteStartRefusal(apiError(503))).toBe(false);
    expect(isDefiniteStartRefusal(new Error('reply lost'))).toBe(false);

    let version = 1;
    const observer = new StartupPreferencesObserver(1, async () => snapshot(version), JSON.stringify, new StartupPreferencesRevisions());
    expect(await throwingRejectionOf(observer.observe('ambiguous start', 1, async () => {
      version++;
      throw apiError(500);
    }, () => publication(), isDefiniteStartRefusal))).toThrow('500');
    observer.closed();
    const closing = observer.prepareClose();
    if (!closing) throw new Error('Expected a pending startup preferences drain');
    expect(await throwingRejectionOf(closing)).toThrow(/persistedVersion":2.*unknown admission/);
  });

  for (const twoClients of [false, true]) {
    test(`rejects shared revision credit on ${twoClients ? 'two sockets' : 'one socket'}`, async () => {
      const sockets: ControlledWebSocket[] = [];
      const clients: GarconTestClient[] = [];
      const startupPreferences = new StartupPreferencesRevisions();
      let sent = 0;
      const server = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        async fetch(request) {
          const path = new URL(request.url).pathname;
          if (path === '/api/v1/app/settings') return Response.json(snapshot(sent > 1 ? 2 : 1));
          expect(path).toBe('/api/v1/chats/start');
          const start = await request.json();
          if (++sent > 1) {
            for (const ws of sockets) ws.receive(JSON.stringify({
              type: 'settings-changed',
              settings: { ...snapshot(2), recentAgentSettings: [{
                agentId: 'direct-openai-compatible', model: 'echo', apiProviderId: 'provider',
                modelEndpointId: 'endpoint', modelProtocol: 'openai-compatible',
              }] },
            }));
          }
          return Response.json({
            success: true, commandType: 'chat-start', clientRequestId: start.clientRequestId,
            chatId: start.chatId, turnId: `synthetic-turn-${sent}`, status: 'accepted',
            acceptedAt: '2026-01-01T00:00:00Z', chat: null,
          }, { status: 202 });
        },
      });
      try {
        const connect = async () => {
          const client = await GarconTestClient.connect(server.url.href, { startupPreferences, createWebSocket: () => {
            const socket = new ControlledWebSocket();
            sockets.push(socket);
            return socket;
          } });
          clients.push(client);
          return client;
        };
        const first = await connect();
        const second = twoClients ? await connect() : first;
        const start = (client: GarconTestClient, chatId: string) => client.startDirectChat({
          chatId, content: 'Synthetic startup', projectPath: '/synthetic',
          agent: {
            agentId: 'direct-openai-compatible',
            agentSettings: { ownerId: 'direct-openai-compatible', schemaVersion: 1, values: {} },
            provider: { providerId: 'provider', endpointId: 'endpoint', model: 'echo', protocol: 'openai-compatible' },
          },
        });
        expect((await start(first, '1234567890123456')).status).toBe('accepted');
        expect(await throwingRejectionOf(start(second, '1234567890123457'))).toThrow(/overlap outstanding revisions 2\.\.2/);
        expect(sent).toBe(1);
        sockets[0]?.finishClose();
        expect(await throwingRejectionOf(first.close())).toThrow('advisory write did not advance revision');
      } finally {
        for (const socket of sockets) socket.finishClose();
        await Promise.allSettled(clients.map(client => client.close()));
        server.stop(true);
      }
    });
  }
});

describe('fixture strays', () => {
  const linux = process.platform === 'linux';
  const controllerMarker = configDirMarker('/fixture/config');
  const workerMarker = configDirMarker('/fixture/worker-config');

  function attribution(overrides: Partial<StrayAttribution>): StrayAttribution {
    return {
      controllerMarker,
      workerMarker,
      local: false,
      controllerRust: false,
      workerRust: false,
      controllerCrashTicks: null,
      workerCrashTicks: null,
      ...overrides,
    };
  }

  function marked(configDir: string, command: string[]): Bun.Subprocess {
    return Bun.spawn(command, {
      env: { PATH: '/usr/bin:/bin', GARCON_CONFIG_DIR: configDir },
      stdin: 'ignore',
      stdout: 'ignore',
      stderr: 'ignore',
    });
  }

  describe.skipIf(!linux)('reaping', () => {
    test('finds only processes that carry the exact marker', async () => {
      const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
      const child = marked(configDir, ['sleep', '30']);
      const neighbour = marked(`${configDir}-other`, ['sleep', '30']);
      try {
        const strays = findFixtureStrays([configDirMarker(configDir)]);
        expect(strays.map(({ pid }) => pid)).toEqual([child.pid]);
        expect(strays[0]!.executable).toBe('sleep');
        expect(strays[0]!.startTimeTicks).toBeLessThanOrEqual(linuxUptimeTicks()!);
      } finally {
        child.kill('SIGKILL');
        neighbour.kill('SIGKILL');
        await Promise.all([child.exited, neighbour.exited]);
      }
    });

    test('kills a marked process that outlives the grace period and reports it', async () => {
      const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
      const child = marked(configDir, ['sleep', '30']);
      const strays = await reapFixtureStrays([configDirMarker(configDir)], 100);
      expect(strays.map(({ pid, executable, outcome }) => [pid, executable, outcome]))
        .toEqual([[child.pid, 'sleep', { kind: 'killed' }]]);
      expect(await child.exited).not.toBe(0);
      expect(child.signalCode).toBe('SIGKILL');
      expect(findFixtureStrays([configDirMarker(configDir)])).toEqual([]);
    });

    test('records the executable of a process whose arguments span lines, never the arguments', async () => {
      const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
      const marker = configDirMarker(configDir);
      const child = marked(configDir, ['/bin/sh', '-c', 'kill -STOP $$', 'secret=first\nsecond line']);
      try {
        const [stray] = findFixtureStrays([marker]);
        expect(stray!.executable).toBe('sh');
        const [classified] = classifyStrays(
          [{ ...stray!, outcome: { kind: 'killed' } }],
          attribution({ controllerMarker: marker, workerMarker: marker }),
        );
        const line = strayLine(classified!);
        expect(line).toBe(`pid=${child.pid} side=shared stack=original outcome=killed executable=sh`);
        expect(line).not.toContain('secret');
      } finally {
        child.kill('SIGKILL');
        await child.exited;
        expect(findFixtureStrays([marker])).toEqual([]);
      }
    });

    test('leaves a marked process that exits within the grace period unreported', async () => {
      const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
      const child = marked(configDir, ['sleep', '0.2']);
      expect(await reapFixtureStrays([configDirMarker(configDir)], 5_000)).toEqual([]);
      expect(await child.exited).toBe(0);
    });
  });

  test('reports only processes it signalled, and a refused signal apart from a kill', async () => {
    const found: FixtureStray[] = [4242, 4243, 4244, 4245, 4246, 4247].map((pid) => ({
      pid, startTimeTicks: 500, executable: 'opencode', marker: workerMarker,
    }));
    const signalled: number[] = [];
    const processes: StrayProcessTable = {
      find: () => found,
      startTimeTicks: (pid) => (pid === 4243 ? 501 : pid === 4244 ? null : 500),
      carriesMarker: (pid) => pid !== 4245,
      kill: (pid) => {
        signalled.push(pid);
        if (pid === 4246) throw Object.assign(new Error('kill() failed: ESRCH'), { code: 'ESRCH' });
        if (pid === 4247) throw Object.assign(new Error('kill() failed: EPERM'), { code: 'EPERM' });
      },
    };
    const reaped = await reapFixtureStrays([workerMarker], 0, processes);
    expect(signalled).toEqual([4242, 4246, 4247]);
    expect(classifyStrays(reaped, attribution({ workerRust: true })).map(strayLine)).toEqual([
      'pid=4242 side=worker stack=rust outcome=killed executable=opencode',
      'pid=4247 side=worker stack=rust outcome=unsignalled error=EPERM executable=opencode',
    ]);
  });

  describe('classification', () => {
    const stray = (marker: string, startTimeTicks = 500, executable = 'opencode'): ReapedStray => ({
      pid: 4242, startTimeTicks, executable, marker, outcome: { kind: 'killed' },
    });

    test('attributes a stray to the side whose marker it carries', () => {
      const [controller, worker] = classifyStrays(
        [stray(controllerMarker), stray(workerMarker)],
        attribution({ workerRust: true }),
      );
      expect([controller!.side, controller!.rust]).toEqual(['controller', false]);
      expect([worker!.side, worker!.rust]).toEqual(['worker', true]);
    });

    test('counts a shared marker as Rust only when every side that exports it runs Rust', () => {
      const shared = { controllerMarker, workerMarker: controllerMarker };
      const sides = (overrides: Partial<StrayAttribution>) => classifyStrays(
        [stray(controllerMarker)], attribution({ ...shared, ...overrides }),
      ).map(({ side, rust }) => [side, rust]);
      expect(sides({ controllerRust: true })).toEqual([['shared', false]]);
      expect(sides({ controllerRust: true, workerRust: true })).toEqual([['shared', true]]);
      expect(sides({ local: true, controllerRust: true })).toEqual([['controller', true]]);
      expect(sides({ local: true, workerRust: true })).toEqual([['controller', false]]);
    });

    test("marks strays that started no later than their own side's latest crash", () => {
      const classified = classifyStrays(
        [stray(workerMarker, 499), stray(workerMarker, 500), stray(workerMarker, 501)],
        attribution({ workerRust: true, workerCrashTicks: 500 }),
      );
      expect(classified.map(({ beforeCrash }) => beforeCrash)).toEqual([true, true, false]);
      expect(classifyStrays([stray(workerMarker)], attribution({})).map(({ beforeCrash }) => beforeCrash))
        .toEqual([false]);
    });

    test("does not excuse one side's stray by the other side's crash", () => {
      const byWorkerCrash = classifyStrays([stray(controllerMarker, 400)], attribution({ workerCrashTicks: 500 }));
      const byControllerCrash = classifyStrays([stray(workerMarker, 400)], attribution({ controllerCrashTicks: 500 }));
      expect([byWorkerCrash[0]!.beforeCrash, byControllerCrash[0]!.beforeCrash]).toEqual([false, false]);
    });

    test('excuses a shared-marker stray that predates either crash', () => {
      const shared = { workerMarker: controllerMarker };
      const beforeCrash = (overrides: Partial<StrayAttribution>) => classifyStrays(
        [stray(controllerMarker, 450)], attribution({ ...shared, ...overrides }),
      )[0]!.beforeCrash;
      expect(beforeCrash({ controllerCrashTicks: 400, workerCrashTicks: 500 })).toBe(true);
      expect(beforeCrash({ workerCrashTicks: 500 })).toBe(true);
      expect(beforeCrash({ controllerCrashTicks: 400 })).toBe(false);
    });

    test('fails Rust-side strays after the crash boundary by default, with an explicit opt-out', () => {
      const classified = classifyStrays(
        [stray(controllerMarker, 600), stray(workerMarker, 400), stray(workerMarker, 600)],
        attribution({ workerRust: true, workerCrashTicks: 500 }),
      );
      const failing = classified.filter(({ marker, startTimeTicks }) => marker === workerMarker && startTimeTicks === 600);
      expect(failingStrays(classified, {})).toEqual(failing);
      expect(failingStrays(classified, { GARCON_TEST_FAIL_ON_STRAYS: '1' })).toEqual(failing);
      expect(failingStrays(classified, { GARCON_TEST_FAIL_ON_STRAYS: '0' })).toEqual([]);
    });

    test('describes a stray on one line, encoding control characters in the executable name', () => {
      const [classified, multiline] = classifyStrays(
        [stray(workerMarker, 400), stray(workerMarker, 600, 'two\nlines\\tab\t')],
        attribution({ workerRust: true, workerCrashTicks: 500 }),
      );
      expect(strayLine(classified!)).toBe('pid=4242 side=worker stack=rust before-crash outcome=killed executable=opencode');
      const line = strayLine(multiline!);
      expect(line).toBe('pid=4242 side=worker stack=rust outcome=killed executable=two\\x0alines\\\\tab\\x09');
      expect(line).not.toContain('\n');
    });

    test('records stray lines under the trace directory only when that sink is enabled', async () => {
      const traceDir = await mkdtemp(join(tmpdir(), 'garcon-stray-trace-'));
      const line = 'pid=4242 side=worker stack=rust executable=opencode';
      try {
        await recordStrays([line], { traceDir, strayLog: '' });
        await recordStrays([line], { traceDir, strayLog: '' });
        expect(await readFile(join(traceDir, 'diagnostics', 'strays.log'), 'utf8')).toBe(`${line}\n${line}\n`);
        await recordStrays([line], { traceDir: '', strayLog: '' });
      } finally {
        await rm(traceDir, { recursive: true, force: true });
      }
    });

    test('appends to the runner stray log when it names one, and writes nothing without strays', async () => {
      const directory = await mkdtemp(join(tmpdir(), 'garcon-stray-log-'));
      const strayLog = join(directory, 'suite.xml.strays');
      try {
        await recordStrays([], { traceDir: directory, strayLog });
        expect(await Bun.file(strayLog).exists()).toBe(false);
        expect(await Bun.file(join(directory, 'diagnostics', 'strays.log')).exists()).toBe(false);
        await recordStrays(['pid=1 side=controller stack=rust executable=a'], { traceDir: '', strayLog });
        await recordStrays(['pid=2 side=worker stack=original executable=b'], { traceDir: '', strayLog });
        expect(await readFile(strayLog, 'utf8')).toBe(
          'pid=1 side=controller stack=rust executable=a\npid=2 side=worker stack=original executable=b\n',
        );
      } finally {
        await rm(directory, { recursive: true, force: true });
      }
    });
  });
});

interface ProxiedConnection {
  client: Socket;
  peer: Socket;
  path: ProxyConnection;
  delivered: ReturnType<typeof collectProxyBytes>;
  returned: ReturnType<typeof collectProxyBytes>;
}

async function withProxiedConnection(run: (connection: ProxiedConnection) => Promise<void>): Promise<void> {
  const accepted = Promise.withResolvers<Socket>();
  const target = createServer(socket => accepted.resolve(socket));
  await new Promise<void>(resolve => target.listen(0, '127.0.0.1', resolve));
  const proxy = await tcpLinkProxy(new URL(`ws://127.0.0.1:${(target.address() as AddressInfo).port}/`));
  const client = connect(Number(new URL(proxy.url).port), '127.0.0.1');
  try {
    const peer = await accepted.promise;
    const [id] = proxy.activeConnectionIds;
    await run({ client, peer, path: proxy.capture(id!), delivered: collectProxyBytes(peer), returned: collectProxyBytes(client) });
  } finally {
    client.destroy();
    await proxy.close();
    await new Promise<void>(resolve => target.close(() => resolve()));
  }
}

function collectProxyBytes(socket: Socket) {
  const chunks: Buffer[] = [];
  let total = 0;
  const watchers = new Set<() => void>();
  socket.on('data', (chunk: Buffer) => {
    chunks.push(chunk);
    total += chunk.length;
    for (const watcher of watchers) watcher();
  });
  return Object.assign(() => Buffer.concat(chunks), {
    atLeast(bytes: number) {
      return withTimeout(new Promise<Buffer>(resolve => {
        const check = () => {
          if (total < bytes) return;
          watchers.delete(check);
          resolve(Buffer.concat(chunks));
        };
        watchers.add(check);
        check();
      }), 10_000, () => `${bytes} bytes delivered through the proxy`);
    },
  });
}

for (const { name, start, path, requestBody } of [
  {
    name: 'Chat Completions', start: () => FakeOpenAiServer.start(), path: '/v1/chat/completions',
    requestBody: { model: 'integration-echo', stream: true, messages: [{ role: 'user', content: 'held' }] },
  },
  {
    name: 'Responses', start: () => FakeOpenAiResponsesServer.start(), path: '/v1/responses',
    requestBody: { model: 'integration-responses-echo', stream: true, store: true, previous_response_id: null,
      input: [{ role: 'user', content: 'held' }] },
  },
]) describe(`${name} held request contract`, () => {
  function send(baseUrl: string, signal?: AbortSignal): Promise<Response> {
    const response = fetch(`${baseUrl}${path}`, {
      method: 'POST', headers: fakeOpenAiRequestHeaders(), body: JSON.stringify(requestBody), signal,
    });
    void response.catch(() => undefined);
    return response;
  }

  test('observes an abort before a response and rejects a stale release', async () => {
    const fake = start();
    const controller = new AbortController();
    try {
      const held = fake.holdNext({ lastUserText: 'held' });
      const response = send(fake.baseUrl, controller.signal);
      const request = await held.received;
      const aborted = held.expectAbort();
      controller.abort();
      expect(await aborted).toBe(request);
      expect(request.abortedAt).not.toBeNull();
      expect(await rejectionOf(response)).toMatchObject({ name: 'AbortError' });
      expect(held.releaseText('stale')).toBe(false);
      fake.assertNoProtocolViolations();
    } finally {
      controller.abort();
      fake.stop();
    }
  }, 15_000);

  test('requires a held request to be released and only settles its response once', async () => {
    const fake = start();
    try {
      const held = fake.holdNext({ lastUserText: 'held' });
      const response = send(fake.baseUrl);
      expect((await held.received).lastUserText).toBe('held');
      expect(() => fake.assertNoProtocolViolations()).toThrow('remained unresolved');
      expect(held.releaseText('x')).toBe(true);
      const reply = await response;
      expect(reply.status).toBe(200);
      expect(await reply.text()).toContain('"x"');
      expect(held.releaseText('stale')).toBe(false);
      fake.assertNoProtocolViolations();
    } finally {
      fake.stop();
    }
  });

  test('does not invalidate a release when an abort arrives later', async () => {
    const fake = start();
    const incoming = new Deferred<Request>();
    const readJson = Request.prototype.json;
    const reading = spyOn(Request.prototype, 'json').mockImplementation(function (this: Request) {
      incoming.resolve(this);
      return readJson.call(this);
    });
    try {
      const held = fake.holdNext({ lastUserText: 'held' });
      const response = send(fake.baseUrl);
      const request = await held.received;
      held.releaseText('synthetic release');
      expect((await response).status).toBe(200);

      (await incoming.promise).signal.dispatchEvent(new Event('abort'));
      expect(request.abortedAt).not.toBeNull();
      fake.assertNoProtocolViolations();
      expect(await held.expectAbort()).toBe(request);
      expect(held.releaseText('stale')).toBe(false);
    } finally {
      reading.mockRestore();
      fake.stop();
    }
  });

  test('rejects an outstanding receive wait on teardown', async () => {
    const fake = start();
    try {
      const held = fake.holdNext({ lastUserText: 'held' });
      const waiting = rejectionOf(held.received);
      fake.stop();
      expect(await waiting).toMatchObject({ message: expect.stringContaining('server stopped') });
    } finally {
      fake.stop();
    }
  });
});

test('a stable-state timeout reports the last completed read', async () => {
  let reads = 0;
  const unavailable = new Deferred<{ status: string }>();
  const waiting = waitForStableState('the operation to settle',
    () => ++reads === 1 ? Promise.resolve({ status: 'running' }) : unavailable.promise,
    value => value.status === 'settled', { timeoutMs: 100, intervalMs: 1 });
  expect(await throwingRejectionOf(waiting)).toThrow('Last value: {"status":"running"}');
});
