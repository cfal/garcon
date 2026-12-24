#!/usr/bin/env bun

import assert from 'node:assert/strict';
import { assertWindowsX64, controllerStartupMs, windowsReopenTimeoutMs, managedExecutor, removeWindowsSmokeRoot, smokeLocalPty, waitForExecutorExit } from './windows-dist-smoke.ts';
import { smokePackagedWorker } from './packaged-worker-probe.js';
import { smokeWebArchive } from './smoke-web-archive.ts';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join, relative, resolve, sep } from 'node:path';
import { rustBundleBinaries, sha256File, verifyHostLicenses } from './rust-packaging.js';

const args = Bun.argv.slice(2);
if (args.length !== 1) throw new Error('Usage: bun scripts/smoke-rust-bundle.js <bundle directory>');
const bundle = resolve(args[0]);
const windows = process.platform === 'win32';
const extension = windows ? '.exe' : '';
const binary = (name) => join(bundle, 'bin', `${name}${extension}`);

async function verifyChecksums() {
  const text = await readFile(join(bundle, 'SHA256SUMS'), 'utf8');
  assert.ok(text.endsWith('\n'), 'SHA256SUMS must end with a newline');
  const listed = new Map();
  for (const line of text.slice(0, -1).split('\n')) {
    const match = /^([0-9a-f]{64}) {2}(.+)$/.exec(line);
    assert.ok(match, `Malformed SHA256SUMS line: ${JSON.stringify(line)}`);
    assert.ok(!listed.has(match[2]), `Duplicate SHA256SUMS entry: ${match[2]}`);
    listed.set(match[2], match[1]);
  }
  const entries = await readdir(bundle, { recursive: true, withFileTypes: true });
  const path = (entry) => relative(bundle, join(entry.parentPath, entry.name)).split(sep).join('/');
  const irregular = entries.filter((entry) => !entry.isFile() && !entry.isDirectory()).map(path);
  assert.deepEqual(irregular, [], 'bundle entries must be regular files or directories');
  const files = entries.filter((entry) => entry.isFile()).map(path).filter((file) => file !== 'SHA256SUMS');
  assert.deepEqual([...listed.keys()].sort(), files.sort(), 'SHA256SUMS must list every bundle file');
  for (const [file, digest] of listed) assert.equal(await sha256File(join(bundle, file)), digest, `${file} checksum`);
  const expected = rustBundleBinaries.map(name => `bin/${name}${extension}`);
  assert.deepEqual(files, [...expected, 'bin/garcon-web.tar'].sort(), 'Unexpected bundle inventory');
  if (windows) {
    assert.equal(process.arch, 'x64');
    assert.deepEqual([...listed.keys()], files);
    for (const name of rustBundleBinaries) assertWindowsX64(await readFile(binary(name)));
  }
}

function environmentWithoutBun() {
  const bunName = `bun${extension}`;
  const PATH = (process.env.PATH ?? '').split(delimiter)
    .filter(directory => directory && !existsSync(join(directory, bunName))
      && !(windows && existsSync(join(directory, 'node.exe'))))
    .join(delimiter);
  assert.equal(Bun.which('bun', { PATH }), null, 'the smoke PATH still resolves bun');
  if (windows) assert.equal(Bun.which('node', { PATH }), null);
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !key.startsWith('GARCON_') && key.toUpperCase() !== 'PATH'));
  return { ...env, PATH };
}

async function startController(env, root, timeoutMs) {
  const started = performance.now();
  const child = Bun.spawn([binary('garcon-controller'), '--port', '0', '--bind-address', '127.0.0.1',
    ...(windows ? ['--disable-auth'] : []),
    '--config-dir', join(root, 'config'), '--workspace-dir', join(root, 'workspace'),
    '--project-base-dir', join(root, 'projects')], { env, cwd: root, stdout: 'pipe', stderr: 'pipe' });
  let output = '';
  const decoder = new TextDecoder();
  const ready = Promise.withResolvers();
  for (const stream of [child.stdout, child.stderr]) {
    (async () => {
      for await (const chunk of stream) {
        output = `${output}${decoder.decode(chunk, { stream: true })}`.slice(-4_000);
        const match = /Started at (http:\/\/\S+)/.exec(output);
        if (match) ready.resolve(match[1]);
      }
    })().catch(ready.reject);
  }
  const timer = setTimeout(() => ready.reject(new Error(`garcon-controller did not start within ${timeoutMs} ms:\n${output}`)), timeoutMs);
  child.exited.then((code) => ready.reject(new Error(`garcon-controller exited (${code}) before it was ready:\n${output}`)));
  try {
    const url = new URL(await ready.promise);
    if (windows) console.log(`Controller ready after ${Math.round(performance.now() - started)} ms`);
    return { child, url };
  } catch (error) {
    child.kill('SIGTERM');
    await child.exited;
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

async function readyLocal(env, root) {
  const deadline = performance.now() + 20000;
  for (;;) {
    const cli = Bun.spawnSync([binary('garcon-cli'), '--config-dir', join(root, 'config'), 'executor', 'list', '--json'],
      { env, cwd: root, stdout: 'pipe', stderr: 'pipe', timeout: 15000 });
    assert.equal(cli.exitCode, 0, cli.stderr.toString());
    const local = JSON.parse(cli.stdout.toString()).executors.find(executor => executor.id === 'local');
    if (local?.availability === 'ready') return local;
    assert.ok(performance.now() < deadline, 'Managed Local did not become ready');
    await Bun.sleep(100);
  }
}

async function stopController(server, executorPid) {
  const pid = server.child.pid;
  server.child.kill('SIGTERM');
  const exit = await server.child.exited;
  if (executorPid) {
    console.log(`Controller ${pid} exited (${exit}), checking managed Local executor ${executorPid}`);
    await waitForExecutorExit(pid, executorPid);
    console.log(`Managed Local executor ${executorPid} retired`);
  }
}

async function smokeControllerAndCli(env) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-bundle-smoke-'));
  let server, executorPid;
  async function startLocal(timeoutMs = controllerStartupMs) {
    server = await startController(env, root, timeoutMs);
    const local = await readyLocal(env, root);
    if (windows) executorPid = await managedExecutor(server.child.pid, binary('garcon-executor'));
    assert.equal(local.executorServices.scriptEvaluation, true);
    if (windows) await smokeLocalPty(server.url, join(root, 'projects'));
  }
  try {
    await mkdir(join(root, 'projects'));
    if (windows) {
      for (const host of [binary('garcon-controller'), binary('garcon-executor')]) {
        await verifyHostLicenses(host, root);
        await smokePackagedWorker(host, root);
      }
    }
    await startLocal();
    const assetPath = await smokeWebArchive(bundle, path =>
      fetch(new URL(path, server.url), { signal: AbortSignal.timeout(5_000) }));
    if (windows) {
      const first = server;
      server = undefined;
      await stopController(first, executorPid);
      executorPid = undefined;
      await startLocal(await windowsReopenTimeoutMs(root));
      console.log('Managed Local PTY and workspace reopen passed.');
    }
    console.log(`garcon-controller served ${assetPath} from the bundle with its managed Local worker ready, and garcon-cli listed its executors, without bun on PATH.`);
  } finally {
    if (server) await stopController(server, executorPid);
    if (windows) await removeWindowsSmokeRoot(root);
    else await rm(root, { recursive: true, force: true });
  }
}

await verifyChecksums();
const env = environmentWithoutBun();
await smokeControllerAndCli(env);
if (!windows) {
  const processes = Bun.spawnSync([process.execPath, join(import.meta.dir, 'smoke-rust-processes.js'), join(bundle, 'bin')],
    { env, stdout: 'inherit', stderr: 'inherit' });
  if (processes.exitCode !== 0) throw new Error(`The controller and executor smoke failed (${processes.exitCode}).`);
}
console.log('The packaged controller, executor and CLI ran without bun on PATH.');
