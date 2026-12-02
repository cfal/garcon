#!/usr/bin/env bun

import assert from 'node:assert/strict';
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { BoundedLog } from '../integration-tests/support/bounded-log.js';
import { pumpLines } from '../integration-tests/support/garcon-process.js';

const args = Bun.argv.slice(2);
const [directory, mode, staticExecutor] = args;
if (!directory || (args.length !== 1 && !(args.length === 3 && mode === '--static-executor' && staticExecutor))) {
  throw new Error('Usage: bun scripts/smoke-rust-processes.js <binary directory> [--static-executor <path>]');
}
const extension = process.platform === 'win32' ? '.exe' : '';
const executor = staticExecutor ? resolve(staticExecutor) : resolve(directory, `garcon-executor${extension}`);
const controller = resolve(directory, `garcon-controller${extension}`);
const root = await mkdtemp(join(tmpdir(), 'garcon-rust-smoke-'));
const processes = [];

async function start(executable, args, readiness, env = process.env) {
  const child = Bun.spawn([executable, ...args], { env, stdout: 'pipe', stderr: 'pipe' });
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

let failed = false;
try {
  const projectDirectory = join(root, 'project with spaces');
  await mkdir(projectDirectory);
  const project = await realpath(projectDirectory);
  const executorPath = process.platform === 'win32' ? project.replaceAll('\\', '/') : project;
  const workerConfig = join(root, 'worker');
  const shellName = 'garcon-smoke-shell';
  const shell = join(root, shellName);
  const shellBody = 'exec /bin/sh\n';
  let workerEnv;
  if (staticExecutor) {
    await writeFile(shell, `#!/bin/sh\n${shellBody}`);
    await chmod(shell, 0o755);
    workerEnv = {
      ...process.env,
      GARCON_CONTROLLER_URL: '',
      GARCON_TERMINAL_SHELL: shellName,
      PATH: [root, process.env.PATH].filter(Boolean).join(delimiter),
    };
  }
  const workerUrl = await start(executor, [
    '--listen', '0', '--bind-address', '0.0.0.0', '--no-tls',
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
    '--port', '0', '--bind-address', '0.0.0.0', '--disable-auth',
    '--config-dir', join(root, 'controller'), '--workspace-dir', join(root, 'workspace'),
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
    if (worker?.availability === 'ready') break;
    assert.ok(performance.now() < deadline, 'The controller did not connect to the worker');
    await Bun.sleep(50);
  }
  const terminalList = `terminals?executorId=${id}`;
  const { terminalRuntimeId } = await api(terminalList);
  assert.ok(terminalRuntimeId);
  const { terminal } = await api('terminals', 'POST', {
    executorId: id, expectedTerminalRuntimeId: terminalRuntimeId, requestId: 'smoke-create',
    requestedInitialWorkingDirectory: executorPath,
  });
  assert.ok(terminal.terminalId);
  assert.equal(terminal.processStatus, 'running');
  assert.equal(await realpath(terminal.initialWorkingDirectory), project);
  assert.ok((await api(terminalList)).terminals.some(item => item.terminalId === terminal.terminalId));
  await api('terminals', 'DELETE', { terminalId: terminal.terminalId, requestId: 'smoke-close' });
  assert.deepEqual((await api(terminalList)).terminals, []);
  if (staticExecutor) {
    // The same executable path worked with a shebang; musl does not retry naked text through sh.
    // The PTY child cannot report its failed exec, so the terminal is created and exits at once.
    const git = Bun.which('git');
    assert.ok(git, 'The smoke needs git on PATH');
    await writeFile(shell, shellBody);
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
    assert.notEqual(exited.exitCode, 0, JSON.stringify(exited));
    console.log(`Without its shebang the same executable exited at once: ${JSON.stringify({ exitCode: exited.exitCode })}`);
    await api('terminals', 'DELETE', { terminalId: naked.terminalId, requestId: 'smoke-no-shebang-close' });
    assert.deepEqual((await api(terminalList)).terminals, []);

    // A child launched through PATH, here Git through a shebang-less wrapper, fails to start.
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
    if (failed) {
      await Promise.all(output);
      console.error(`${executable}:\n${log.values().join('\n')}`);
    }
  }
  await rm(root, { recursive: true, force: true });
}
