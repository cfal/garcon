#!/usr/bin/env bun

import assert from 'node:assert/strict';
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { armExecutor } from './verify-arm64-executor.ts';
import { smokePackagedWorker } from './packaged-worker-probe.js';
import { linuxLibcs, staticExecutorName, verifyHostLicenses } from './rust-packaging.js';
import { basename, delimiter, join, resolve } from 'node:path';
import { BoundedLog } from '../integration-tests/support/bounded-log.js';
import { GarconTestClient } from '../integration-tests/support/garcon-client.js';
import { pumpLines } from '../integration-tests/support/garcon-process.js';

const args = Bun.argv.slice(2);
const [directory, mode, staticExecutor] = args;
const cliIpc = args.length === 2 && mode === '--cli-ipc';
if (!directory || (args.length !== 1 && !cliIpc && !(args.length === 3 && mode === '--static-executor' && staticExecutor))) {
  throw new Error('Usage: bun scripts/smoke-rust-processes.js <binary directory> [--cli-ipc | --static-executor <path>]');
}
const extension = process.platform === 'win32' ? '.exe' : '';
const executor = staticExecutor ? resolve(staticExecutor) : resolve(directory, `garcon-executor${extension}`);
const controller = resolve(directory, `garcon-controller${extension}`);
const cli = resolve(directory, `garcon-cli${extension}`);
const root = await mkdtemp(join(tmpdir(), 'garcon-rust-smoke-'));
const processes = [];

async function start(executable, args, readiness, env = process.env) {
  const child = Bun.spawn([executable, ...args], { env, cwd: root, stdout: 'pipe', stderr: 'pipe' });
  const ready = Promise.withResolvers();
  const log = new BoundedLog(100);
  const output = [['stdout', child.stdout], ['stderr', child.stderr]].map(([name, stream]) =>
    pumpLines(stream, name, () => {}, value => {
      log.push(value);
      const url = readiness(value.slice(name.length + 3));
      if (url) ready.resolve(url);
    }).catch(error => {
      log.push(`[${name}] ${error}`);
      ready.reject(error);
    }));
  processes.push({ child, executable, log, output });
  const exited = child.exited.then(code => {
    throw new Error(`${executable} exited (${code}) before it was ready`);
  });
  let timer;
  try {
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${executable} did not start`)), 30_000);
    });
    const address = new URL(await Promise.race([ready.promise, exited, deadline]));
    address.hostname = '127.0.0.1';
    return address;
  } finally {
    clearTimeout(timer);
  }
}

async function cliJson(config, role, ...args) {
  const child = Bun.spawn([cli, '--config-dir', config, '--runtime', role, ...args, '--json'], { stdout: 'pipe', stderr: 'pipe' });
  const timer = setTimeout(() => child.kill(), 30_000);
  try {
    const [code, stdout, stderr] = await Promise.all([child.exited, child.stdout.text(), child.stderr.text()]);
    assert.equal(code, 0, stderr);
    return JSON.parse(stdout);
  } finally {
    clearTimeout(timer);
  }
}

async function readTicketFromPty(origin, terminal, inventory, executorId, project, title, windows) {
  const client = await GarconTestClient.connect(origin.href, { executorId });
  const attachmentId = crypto.randomUUID();
  try {
    let cursor = client.markEvents();
    client.sendTerminal({ type: 'terminal-attach', terminalId: terminal.terminalId, attachmentId,
      attachmentEpoch: inventory.attachmentEpoch, clientId: 'cli-ipc-smoke', afterSequence: 0, intent: 'restore' });
    await client.waitForEvent(event => event.type === 'terminal-attached' && event.attachmentId === attachmentId,
      'IPC smoke terminal attachment', { afterIndex: cursor });
    const input = data => client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId, data });
    const cursorQuery = '\x1b[6n';
    let output = '';
    let scanned = 0;
    let cursorReplies = 0;
    function readOutput() {
      for (const event of client.eventsSince(cursor)) {
        cursor++;
        if (event.attachmentId !== attachmentId) continue;
        if (event.type === 'terminal-attached') output += event.replay.map(chunk => chunk.data).join('');
        if (event.type === 'terminal-output') output += event.data;
        if (event.type === 'terminal-replay-batch') {
          output += event.chunks.map(chunk => Buffer.from(chunk.dataBase64, 'base64').toString('utf8')).join('');
        }
      }
      for (let offset = output.indexOf(cursorQuery, scanned); offset >= 0; offset = output.indexOf(cursorQuery, scanned)) {
        input('\x1b[1;1R');
        cursorReplies++;
        scanned = offset + cursorQuery.length;
      }
      scanned = Math.max(scanned, output.length - cursorQuery.length + 1);
    }
    const deadline = performance.now() + 30_000;
    async function waitForOutput(ready, description) {
      for (;;) {
        readOutput();
        if (ready()) return;
        const remaining = deadline - performance.now();
        if (remaining <= 0) throw new Error(`Timed out waiting for ${description}.\n${client.describeEvents()}`);
        await client.waitForEvent(event => event.attachmentId === attachmentId
          && (event.type === 'terminal-output' || event.type === 'terminal-replay-batch'),
        description, { afterIndex: cursor, timeoutMs: remaining });
      }
    }
    if (windows) await waitForOutput(() => cursorReplies > 0 || /\bPS [^\r\n]*> /.test(output), 'PowerShell PTY startup');
    else readOutput();

    const quote = value => windows ? `'${value.replaceAll("'", "''")}'` : `'${value.replaceAll("'", "'\\''")}'`;
    const command = `${windows ? '& ' : ''}${quote(cli)} ticket list --project ${quote(project)} --json`;
    const beforeCommand = output.length;
    input(`${command}\r`);
    await waitForOutput(() => output.includes(title, beforeCommand), 'CLI ticket from inherited worker role in PTY');
    console.log(`PTY startup cursor-position replies: ${cursorReplies}`);
  } finally {
    await client.close();
  }
}

let failed = false;
try {
  const libc = basename(executor) === armExecutor ? 'musl' : linuxLibcs.find(libc => basename(executor) === staticExecutorName(libc));
  if (staticExecutor) assert.ok(libc, 'Unexpected standalone executor name');
  for (const host of [controller, executor]) {
    await verifyHostLicenses(host, root);
    await smokePackagedWorker(host, root);
  }
  const projectDirectory = join(root, 'project with spaces');
  await mkdir(projectDirectory);
  const project = await realpath(projectDirectory);
  const executorPath = process.platform === 'win32' ? project.replaceAll('\\', '/') : project;
  const workerConfig = join(root, 'worker');
  const controllerConfig = join(root, 'controller');
  const shellName = 'garcon-smoke-shell';
  const shell = join(root, shellName);
  let workerEnv = cliIpc ? { ...process.env, GARCON_CONTROLLER_URL: '',
    GARCON_TERMINAL_SHELL: process.platform === 'win32' ? 'powershell.exe' : '/bin/sh' } : undefined;
  if (staticExecutor) {
    await writeFile(shell, '#!/bin/sh\nexec /bin/sh\n');
    await chmod(shell, 0o755);
    workerEnv = {
      ...process.env,
      GARCON_CONTROLLER_URL: '',
      GARCON_TERMINAL_SHELL: shellName,
      PATH: [root, process.env.PATH].filter(Boolean).join(delimiter),
    };
  }
  const workerUrl = await start(executor, [
    '--listen', '0', '--bind-address', '127.0.0.1', '--no-tls',
    '--config-dir', workerConfig, '--project-base-dir', root,
  ], line => {
    if (!line.startsWith('{')) return undefined;
    const frame = JSON.parse(line);
    return frame.type === 'executor-listening' ? frame.url : undefined;
  }, workerEnv);
  const connection = Bun.spawnSync([executor, 'connection-url', '--no-tls',
    '--config-dir', workerConfig, '--advertise-url', workerUrl.href]);
  assert.equal(connection.exitCode, 0, connection.stderr.toString());

  const origin = await start(controller, [
    '--port', '0', '--bind-address', '127.0.0.1', '--disable-auth',
    '--config-dir', controllerConfig, '--workspace-dir', join(root, 'workspace'),
    '--project-base-dir', root,
  ], line => /Started at (http:\/\/\S+)/.exec(line)?.[1]);

  async function api(path, method = 'GET', body, expectedStatus) {
    const reply = await fetch(new URL(`/api/v1/${path}`, origin), {
      method, signal: AbortSignal.timeout(5_000),
      ...(body && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
    });
    const text = await reply.text();
    const message = `${method} ${path}: HTTP ${reply.status}: ${text}`;
    if (expectedStatus === undefined) assert.ok(reply.ok, message);
    else assert.equal(reply.status, expectedStatus, message);
    return text ? JSON.parse(text) : null;
  }

  const { id } = await api('executors', 'POST', {
    label: 'Smoke worker', direction: 'controller-connects', noTls: true,
    connectionUrl: connection.stdout.toString().trim(),
  });
  const deadline = performance.now() + 15_000;
  while (true) {
    const worker = (await api('executors')).executors.find(executor => executor.id === id);
    if (worker?.availability === 'ready') {
      assert.equal(worker.executorServices.scriptEvaluation, true);
      break;
    }
    assert.ok(performance.now() < deadline, 'The controller did not connect to the worker');
    await Bun.sleep(50);
  }
  const terminalList = `terminals?executorId=${id}`;
  const inventory = await api(terminalList);
  const { terminalRuntimeId } = inventory;
  assert.ok(terminalRuntimeId);
  const { terminal } = await api('terminals', 'POST', {
    executorId: id, expectedTerminalRuntimeId: terminalRuntimeId, requestId: 'smoke-create',
    requestedInitialWorkingDirectory: executorPath,
  });
  assert.ok(terminal.terminalId);
  assert.equal(terminal.processStatus, 'running');
  assert.equal(await realpath(terminal.initialWorkingDirectory), project);
  assert.ok((await api(terminalList)).terminals.some(item => item.terminalId === terminal.terminalId));
  if (cliIpc) {
    const project = 'IPC smoke project';
    const title = 'Synthetic ticket created through the worker IPC endpoint';
    assert.deepEqual((await cliJson(controllerConfig, 'controller', 'ticket', 'list', '--project', project)).items, []);
    const policyRoute = `script-permissions/executors/${encodeURIComponent(id)}`;
    const policy = await api(policyRoute);
    await api(policyRoute, 'PUT', {
      policyRevision: policy.policyRevision,
      script: policy.script,
      cliPermissions: {
        mode: 'custom', scope: 'this-executor',
        rules: { ...policy.effectiveCliPermissions.rules, read_tickets: 'allow', write_tickets: 'allow' },
      },
      allowExecutorManagement: policy.allowExecutorManagement,
    });
    const delegated = await cliJson(workerConfig, 'executor', 'ticket', 'create', '--title', title, '--project', project);
    assert.equal(delegated.ticket.title, title);
    assert.deepEqual(delegated.ticket.createdBy, { kind: 'executor', executorId: id, declaredChatId: null });
    const direct = await cliJson(controllerConfig, 'controller', 'ticket', 'list', '--project', project);
    assert.equal(direct.items.length, 1);
    assert.equal(direct.items[0].id, delegated.ticket.id);
    await readTicketFromPty(origin, terminal, inventory, id, project, title, process.platform === 'win32');
    console.log(`Shipped CLI IPC: controller and worker endpoints with delegated ticket reply and ${process.platform === 'win32' ? 'PowerShell' : 'shell'} PTY child.`);
  }
  await api('terminals', 'DELETE', { terminalId: terminal.terminalId, requestId: 'smoke-close' });
  assert.deepEqual((await api(terminalList)).terminals, []);
  if (staticExecutor) {
    const git = Bun.which('git');
    assert.ok(git, 'The smoke needs git on PATH');
    await writeFile(shell, 'exit 42\n');
    const { terminal: naked } = await api('terminals', 'POST', {
      executorId: id, expectedTerminalRuntimeId: terminalRuntimeId, requestId: 'smoke-no-shebang',
      requestedInitialWorkingDirectory: executorPath,
    });
    const exitDeadline = performance.now() + 30_000;
    let exited;
    while (true) {
      exited = (await api(terminalList)).terminals.find(item => item.terminalId === naked.terminalId);
      if (exited?.processStatus === 'exited') break;
      assert.ok(performance.now() < exitDeadline, `The terminal kept running without a shebang: ${JSON.stringify(exited)}`);
      await Bun.sleep(50);
    }
    assert.equal(exited.exitCode, libc === 'glibc' ? 42 : 1, JSON.stringify(exited));
    console.log(`Terminal script without a shebang exited with code ${exited.exitCode} on ${libc}.`);
    await api('terminals', 'DELETE', { terminalId: naked.terminalId, requestId: 'smoke-no-shebang-close' });
    assert.deepEqual((await api(terminalList)).terminals, []);

    for (const args of [['init', '-q'], ['-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid',
      'commit', '-q', '--allow-empty', '-m', 'smoke']]) {
      assert.equal(Bun.spawnSync([git, ...args], { cwd: project }).exitCode, 0);
    }
    const wrapperRan = join(root, 'git-wrapper-ran');
    await writeFile(join(root, 'git'), `: > '${wrapperRan}'\nexec '${git}' "$@"\n`);
    await chmod(join(root, 'git'), 0o755);
    const refused = await api(`git/status?${new URLSearchParams({ executorId: id, project: executorPath })}`, 'GET', undefined, 500);
    assert.equal(refused.errorCode, 'GIT_OPERATION_FAILED', JSON.stringify(refused));
    assert.match(refused.error, /Exec format error/);
    assert.equal(await Bun.file(wrapperRan).exists(), false);
    console.log('Git through a shebang-less wrapper on PATH failed to start.');
  }
  console.log('Controller and executor started, connected, and created and closed an executor PTY.');
} catch (error) {
  failed = true;
  throw error;
} finally {
  for (const { child, executable, log, output } of processes.reverse()) {
    if (child.exitCode === null) child.kill();
    await child.exited;
    await Promise.all(output);
    if (failed) console.error(`${executable}:\n${log.values().join('\n')}`);
  }
  await rm(root, { recursive: true, force: true });
}
