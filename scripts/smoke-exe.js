#!/usr/bin/env bun

import path from 'node:path';
import os from 'node:os';
import { randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { PI_DISCOVERY_MODELS, preparePiModelDiscoveryFixture } from '../integration-tests/support/pi-model-discovery-fixture.js';
import { PI_BINARY } from '../integration-tests/support/pinned-agent-binaries.js';

const SERVER_READY_PATTERN = /Started at (http:\/\/[^\s]+)/;
const STARTUP_TIMEOUT_MS = 45000;
const SHUTDOWN_TIMEOUT_MS = 15000;
const SMOKE_CHAT_ID = '1767225600000000';
const basePath = Bun.argv.find(argument => argument.startsWith('--base-path='))?.slice('--base-path='.length) ?? '';
const piBinary = Bun.argv.find(argument => argument.startsWith('--pi-path='))?.slice('--pi-path='.length) ?? PI_BINARY;
const EXPECTED_BUNDLED_PREAMBLES = [
  ['5c3a9b1c-f675-4bca-9a8f-239cd4c38b87', 'Garcon: Chat identity'],
  ['36edcbed-0d64-4d8e-b3df-3f1b1f8602b9', 'Garcon: Inter-chat messages'],
  ['3462ad70-c497-4009-b11a-79474dfb292a', 'Garcon: Delegated agents'],
  ['d5597052-6f66-4564-b9fa-bd8660725c47', 'Garcon: Scheduled prompts'],
  ['9b0a6bc3-92fc-4472-9cb9-8481590111f3', 'Garcon: Tickets'],
  ['5eb1abe3-188b-407f-aa9d-4ca4ed065c66', 'Garcon: Captain'],
];
const SMOKE_ISOLATION_ENV_KEYS = new Set([
  'GARCON_CONFIG_DIR',
  'GARCON_RUNTIME',
  'GARCON_CLI_RUNTIME',
  'GARCON_WORKSPACE_DIR',
  'GARCON_WORKSPACE',
  'GARCON_PORT',
  'GARCON_BIND_ADDRESS',
  'GARCON_PUBLIC_URL',
  'GARCON_BASE_PATH',
  'GARCON_CONTROLLER_URL',
  'GARCON_EXECUTOR_ADVERTISE_URL',
  'GARCON_PROJECT_BASE_DIR',
  'GARCON_DISABLE_AUTH',
  'GARCON_AGENT_EXECUTOR_CONFIG',
  'DISABLE_AUTH',
  'PI_PACKAGE_DIR',
]);
const executableNamesByHost = {
  'linux-x64': { server: 'garcon-linux-x64', cli: 'garcon-cli-linux-x64' },
  'darwin-arm64': { server: 'garcon-darwin-arm64', cli: 'garcon-cli-darwin-arm64' },
};

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isolatedServerEnvironment(piAgentDir) {
  const environment = { ...process.env };
  for (const key of Object.keys(environment)) {
    if (SMOKE_ISOLATION_ENV_KEYS.has(key.toUpperCase())) delete environment[key];
  }
  environment.PI_CODING_AGENT_DIR = piAgentDir;
  environment.PI_OFFLINE = '1';
  environment.PI_TELEMETRY = '0';
  environment.GARCON_PI_BINARY = piBinary;
  return environment;
}

async function waitForServerUrl(processHandle) {
  let output = '';
  let resolveStarted;
  let rejectStarted;
  const startedPromise = new Promise((resolve, reject) => {
    resolveStarted = resolve;
    rejectStarted = reject;
  });

  const scan = (textChunk) => {
    output += textChunk;
    const match = output.match(SERVER_READY_PATTERN);
    if (match) {
      resolveStarted(match[1]);
    }
  };

  const pump = async (stream) => {
    const reader = stream?.getReader();
    if (!reader) return;
    const decoder = new TextDecoder();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        scan(decoder.decode(value, { stream: true }));
      }
      const trailing = decoder.decode();
      if (trailing) scan(trailing);
    } catch (error) {
      rejectStarted(error);
    } finally {
      reader.releaseLock();
    }
  };

  const stdoutPump = pump(processHandle.stdout);
  const stderrPump = pump(processHandle.stderr);

  const timeoutPromise = delay(STARTUP_TIMEOUT_MS).then(() => {
    throw new Error(`Timed out waiting for server startup. Captured output:\n${output}`);
  });

  const exitPromise = processHandle.exited.then((code) => {
    throw new Error(`Executable exited early with code ${code}. Captured output:\n${output}`);
  });

  const url = new URL(await Promise.race([startedPromise, timeoutPromise, exitPromise]));
  url.hostname = '127.0.0.1';
  await Promise.race([stdoutPump, delay(50)]);
  await Promise.race([stderrPump, delay(50)]);
  return { url: url.href.replace(/\/$/, ''), getOutput: () => output };
}

async function stopProcess(processHandle) {
  processHandle.kill('SIGTERM');
  await Promise.race([
    processHandle.exited,
    delay(SHUTDOWN_TIMEOUT_MS).then(() => {
      processHandle.kill('SIGKILL');
      return processHandle.exited;
    }),
  ]);
}

async function authenticatedFetch(url, credentials) {
  const unauthenticated = await fetch(`${url}/api/v1/preambles`);
  if (unauthenticated.status !== 401) throw new Error('Smoke server must reject unauthenticated API requests');
  const response = await fetch(`${url}/api/v1/auth/login`, {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(credentials),
  });
  const login = await response.json();
  if (!response.ok || typeof login.token !== 'string') throw new Error('Smoke server authentication failed');
  return (input, init = {}) => {
    const headers = new Headers(init.headers);
    headers.set('Authorization', `Bearer ${login.token}`);
    return fetch(input, { ...init, headers });
  };
}

async function assertBundledPreambles(url, apiFetch) {
  const response = await apiFetch(`${url}/api/v1/preambles`);
  if (!response.ok) {
    throw new Error(`Expected GET /api/v1/preambles to succeed, received ${response.status}`);
  }
  const snapshot = await response.json();
  const installed = snapshot.preambles?.map(({ id, title, enabled }) => [id, title, enabled]);
  const expected = EXPECTED_BUNDLED_PREAMBLES.map(([id, title]) => [id, title, false]);
  if (snapshot.revision !== 1 || JSON.stringify(installed) !== JSON.stringify(expected)) {
    throw new Error(`Executable did not install the bundled preamble catalog: ${JSON.stringify(snapshot)}`);
  }
}

async function assertPiModelDiscovery(url, apiFetch, executorId = '') {
  const query = new URLSearchParams({ agent: 'pi', ...(executorId ? { executorId } : {}) });
  const response = await apiFetch(`${url}/api/v1/models?${query}`);
  const body = await response.json();
  const models = body.catalog?.agents?.find((agent) => agent.id === 'pi')?.models ?? [];
  if (!response.ok || PI_DISCOVERY_MODELS.some((value) => !models.some((model) => model.value === value))) {
    throw new Error(`External Pi CLI extension discovery failed: ${JSON.stringify(body)}`);
  }
}

async function assertCompiledExecutor(url, executorCommand, workspaceDir, apiFetch, piAgentDir) {
  const response = await apiFetch(`${url}/api/v1/executors`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      label: 'Compiled Worker', direction: 'executor-connects', noTls: true,
    }),
  });
  if (!response.ok) throw new Error(`Unable to configure compiled worker: ${response.status}`);
  const configured = await response.json();
  const connection = new URL(configured.connectionUrl);
  connection.protocol = 'ws:';
  connection.host = new URL(url).host;
  connection.hostname = '127.0.0.1';
  const worker = Bun.spawn({
    cmd: [
      ...executorCommand,
      '--no-tls', '--config-dir', path.join(workspaceDir, 'worker'),
      '--project-base-dir', workspaceDir,
    ],
    env: { ...isolatedServerEnvironment(piAgentDir), GARCON_CONTROLLER_URL: connection.href },
    stdout: 'ignore',
    stderr: 'pipe',
  });
  const workerErrors = new Response(worker.stderr).text();
  try {
    const deadline = Date.now() + STARTUP_TIMEOUT_MS;
    while (true) {
      if (worker.exitCode !== null) throw new Error(`Compiled worker exited with code ${worker.exitCode}: ${await workerErrors}`);
      const snapshot = await apiFetch(`${url}/api/v1/executors`).then((result) => result.json());
      if (snapshot.executors?.some((executor) => executor.id === configured.id && executor.availability === 'ready')) break;
      if (Date.now() >= deadline) throw new Error('Compiled worker did not become ready');
      await delay(50);
    }
    const inspectionUrl = new URL(`${url}/api/v1/chats/validate-start`);
    inspectionUrl.searchParams.set('executorId', configured.id);
    inspectionUrl.searchParams.set('path', workspaceDir);
    const inspection = await apiFetch(inspectionUrl);
    if (!inspection.ok || !(await inspection.json()).valid) {
      throw new Error('Compiled worker project inspection failed');
    }
    await assertPiModelDiscovery(url, apiFetch, configured.id);
    const terminalsUrl = `${url}/api/v1/terminals`;
    const inventory = await apiFetch(`${terminalsUrl}?executorId=${configured.id}`).then(result => result.json());
    const created = await apiFetch(terminalsUrl, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ executorId: configured.id, expectedTerminalRuntimeId: inventory.terminalRuntimeId,
        requestId: 'compiled-terminal', requestedInitialWorkingDirectory: workspaceDir }),
    });
    const terminal = await created.json();
    if (!created.ok || !terminal.terminal?.terminalId) throw new Error(`Compiled worker PTY failed: ${JSON.stringify(terminal)}`);
    const removed = await apiFetch(terminalsUrl, {
      method: 'DELETE', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ terminalId: terminal.terminal.terminalId, requestId: 'compiled-terminal-stop' }),
    });
    if (!removed.ok) throw new Error('Compiled worker PTY cleanup failed');
  } finally {
    await stopProcess(worker);
  }
}

async function waitForTranscriptResult(url, token, chatId, getServerOutput, apiFetch) {
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  let lastStatus = 0;
  let lastBody = '';
  while (Date.now() < deadline) {
    const response = await apiFetch(`${url}/api/v1/chats/search`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ query: token }),
    });
    lastStatus = response.status;
    lastBody = await response.text();
    if (response.ok) {
      let body = null;
      try {
        body = JSON.parse(lastBody);
      } catch {
        // The final diagnostic retains a malformed response body.
      }
      if (body?.results?.some((result) => result.chatId === chatId)) return;
    }
    await delay(50);
  }
  throw new Error(
    `Transcript search did not return ${chatId}; last status was ${lastStatus}; `
      + `last body was ${lastBody || '<empty>'}. Captured output:\n${getServerOutput()}`,
  );
}

// The handoff artifact renders on the embedded token-fitting Worker.
async function assertCompiledTokenFitting(url, chatId, getServerOutput, apiFetch) {
  const query = new URLSearchParams({ chatId, contextWindowTokens: '131072' });
  const response = await apiFetch(`${url}/api/v1/chats/handoff-artifact?${query}`);
  const body = await response.text();
  if (!response.ok || !body.includes('embeddedworkertoken')) {
    throw new Error(
      `Compiled token fitting failed with ${response.status}: ${body || '<empty>'}. `
        + `Captured output:\n${getServerOutput()}`,
    );
  }
}

// Transcript export renders on the embedded transcript-rendering Worker.
async function assertCompiledTranscriptRendering(url, chatId, getServerOutput, apiFetch) {
  const query = new URLSearchParams({ chatId, format: 'xml' });
  const response = await apiFetch(`${url}/api/v1/chats/export?${query}`);
  const body = await response.text();
  if (!response.ok || !body.includes('embeddedworkertoken')) {
    throw new Error(
      `Compiled transcript rendering failed with ${response.status}: ${body || '<empty>'}. `
        + `Captured output:\n${getServerOutput()}`,
    );
  }
}

function getHostTarget() {
  return `${process.platform}-${process.arch}`;
}

function parseExecutablePaths(argv) {
  const explicitPath = argv.find((argument) => argument.startsWith('--path='));
  const explicitCliPath = argv.find((argument) => argument.startsWith('--cli-path='));
  if (explicitPath) {
    const names = executableNamesByHost[getHostTarget()];
    if (!names && !explicitCliPath) {
      throw new Error(`--cli-path is required on unsupported host ${getHostTarget()}.`);
    }
    const server = path.resolve(process.cwd(), explicitPath.slice('--path='.length));
    const cli = explicitCliPath
      ? path.resolve(process.cwd(), explicitCliPath.slice('--cli-path='.length))
      : path.resolve(path.dirname(server), names.cli);
    return { server, cli };
  }

  const explicitTarget = argv.find((argument) => argument.startsWith('--target='));
  if (explicitTarget) {
    const target = explicitTarget.slice('--target='.length).trim();
    const names = executableNamesByHost[target];
    if (!names) {
      const supportedTargets = Object.keys(executableNamesByHost).join(', ');
      throw new Error(`Unsupported smoke target "${target}". Supported targets: ${supportedTargets}.`);
    }
    return {
      server: path.resolve(process.cwd(), 'dist', names.server),
      cli: path.resolve(process.cwd(), 'dist', names.cli),
    };
  }

  const names = executableNamesByHost[getHostTarget()];
  if (!names) {
    const supportedTargets = Object.keys(executableNamesByHost).join(', ');
    throw new Error(`Unsupported host target "${getHostTarget()}". Supported targets: ${supportedTargets}.`);
  }

  return {
    server: path.resolve(process.cwd(), 'dist', names.server),
    cli: path.resolve(process.cwd(), 'dist', names.cli),
  };
}

async function run() {
  const executablePaths = parseExecutablePaths(Bun.argv.slice(2));
  const executablePath = executablePaths.server;
  const executorPath = Bun.argv.find(argument => argument.startsWith('--executor-path='))?.slice('--executor-path='.length);
  const executorCommand = executorPath ? [path.resolve(executorPath)] : [executablePath, 'executor'];
  if (!(await Bun.file(executablePath).exists())) {
    throw new Error(`Missing executable at ${executablePath}. Run "bun run build-exe:original" first.`);
  }
  if (!(await Bun.file(executablePaths.cli).exists())) {
    throw new Error(`Missing CLI executable at ${executablePaths.cli}. Run "bun run build-exe:original" first.`);
  }
  if (!Bun.which(piBinary)) {
    throw new Error('Missing pinned Pi CLI. Run "bun run setup:integration" before build-exe:original:smoke.');
  }
  const cliHelp = Bun.spawnSync([executablePaths.cli, '--help']);
  if (cliHelp.exitCode !== 0 || !cliHelp.stdout.toString().startsWith('Usage:\n  garcon-cli')) {
    throw new Error(`CLI executable help smoke check failed for ${executablePaths.cli}.`);
  }
  const executorHelp = Bun.spawnSync([...executorCommand, '--help']);
  if (executorHelp.exitCode !== 0 || !executorHelp.stdout.toString().includes('garcon executor connection-url')) {
    throw new Error(`Executor help smoke check failed for ${executorCommand.join(' ')}.`);
  }

  const fixtureDir = await mkdtemp(path.join(os.tmpdir(), 'garcon-exe-smoke-'));
  const workspaceDir = path.join(fixtureDir, 'workspace');
  const configDir = path.join(fixtureDir, 'config');
  const piAgentDir = await preparePiModelDiscoveryFixture(fixtureDir);
  const credentials = { username: 'smoke', password: crypto.randomUUID() };
  await mkdir(configDir, { mode: 0o700 });
  await writeFile(path.join(configDir, 'auth.json'), JSON.stringify({
    username: credentials.username,
    ownerKey: credentials.username,
    credentialRevision: 1,
    jwtSecret: randomBytes(32).toString('hex'),
    passwordHash: await Bun.password.hash(credentials.password, { algorithm: 'bcrypt', cost: 12 }),
  }), { mode: 0o600 });
  const spawnServer = () => Bun.spawn({
    cmd: [
      executablePath,
      '--port',
      '0',
      '--base-path',
      basePath,
      '--bind-address',
      '0.0.0.0',
      '--config-dir',
      configDir,
      '--workspace-dir',
      workspaceDir,
      '--project-base-dir',
      workspaceDir,
    ],
    env: isolatedServerEnvironment(piAgentDir),
    stdout: 'pipe',
    stderr: 'pipe',
  });

  let child = spawnServer();
  try {
    let started = await waitForServerUrl(child);
    const apiFetch = await authenticatedFetch(started.url, credentials);
    const searchDatabase = path.join(workspaceDir, 'transcript-search', 'index.sqlite');

    if (await Bun.file(searchDatabase).exists()) {
      throw new Error('Default-off executable unexpectedly created a transcript search database.');
    }
    await assertBundledPreambles(started.url, apiFetch);
    await assertPiModelDiscovery(started.url, apiFetch);
    await assertCompiledExecutor(started.url, executorCommand, workspaceDir, apiFetch, piAgentDir);
    await stopProcess(child);

    await writeFile(
      path.join(workspaceDir, 'project-settings.json'),
      JSON.stringify({ features: { transcriptSearch: { enabled: true } } }),
    );
    const transcriptPath = path.join(workspaceDir, 'smoke-session.jsonl');
    await writeFile(transcriptPath, `${JSON.stringify({
      sessionId: 'smoke-session',
      uuid: 'smoke-user-message',
      type: 'user',
      timestamp: '2026-01-01T00:00:00.000Z',
      message: { role: 'user', content: 'embeddedworkertoken' },
    })}\n`);
    await writeFile(path.join(workspaceDir, 'chats.json'), JSON.stringify({
      version: 6,
      sessions: {
        [SMOKE_CHAT_ID]: {
          agentId: 'claude',
          parentChatId: null,
          lineage: null,
          nativeSession: {
            ownerId: 'claude',
            schemaVersion: 1,
            value: {
              path: transcriptPath,
              agentSessionId: 'smoke-session',
            },
          },
          agentOwnershipEpoch: 'smoke-ownership-epoch',
          carryOverSegments: [],
          nativeSeedReceipt: null,
          carryOverMigrationQuarantine: null,
          agentSettingsById: {
            claude: { ownerId: 'claude', schemaVersion: 1, values: {} },
          },
          tags: [],
          agentSessionId: 'smoke-session',
          projectPath: workspaceDir,
          model: 'fable',
        },
      },
    }));
    child = spawnServer();
    started = await waitForServerUrl(child);

    const rootResponse = await fetch(`${started.url}/`);
    if (!rootResponse.ok) {
      throw new Error(`Expected GET / to succeed, received ${rootResponse.status}`);
    }
    const contentType = rootResponse.headers.get('content-type') || '';
    if (!contentType.includes('text/html')) {
      throw new Error(`Expected GET / to return text/html, got "${contentType || 'none'}"`);
    }

    const html = await rootResponse.text();
    const appAssetMatch = html.match(/\/_app\/[^"'\s>]+/);
    if (!appAssetMatch) {
      throw new Error('Could not find a /_app/ asset URL in index.html response.');
    }

    const assetResponse = await fetch(`${started.url}${appAssetMatch[0]}`);
    if (!assetResponse.ok) {
      throw new Error(`Expected GET ${appAssetMatch[0]} to succeed, received ${assetResponse.status}`);
    }

    if (!(await Bun.file(searchDatabase).exists())) {
      throw new Error(
        `Enabled executable did not create the shared transcript search index. Captured output:\n${started.getOutput()}`,
      );
    }

    await waitForTranscriptResult(
      started.url,
      'embeddedworkertoken',
      SMOKE_CHAT_ID,
      started.getOutput,
      apiFetch,
    );
    await assertCompiledTokenFitting(started.url, SMOKE_CHAT_ID, started.getOutput, apiFetch);
    await assertCompiledTranscriptRendering(started.url, SMOKE_CHAT_ID, started.getOutput, apiFetch);
    await stopProcess(child);

    child = spawnServer();
    started = await waitForServerUrl(child);
    await waitForTranscriptResult(
      started.url,
      'embeddedworkertoken',
      SMOKE_CHAT_ID,
      started.getOutput,
      apiFetch,
    );
  } finally {
    await stopProcess(child);
    await rm(fixtureDir, { recursive: true, force: true });
  }

  console.log(`Smoke check passed for ${executablePath} and ${executablePaths.cli}`);
}

run().catch((error) => {
  console.error(error.message);
  process.exit(1);
});
