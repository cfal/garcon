#!/usr/bin/env bun

import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join, relative, resolve, sep } from 'node:path';
import { rustBundleBinaries, sha256File } from './rust-packaging.js';

const args = Bun.argv.slice(2);
if (args.length !== 1) throw new Error('Usage: bun scripts/smoke-rust-bundle.js <bundle directory>');
const bundle = resolve(args[0]);
const extension = process.platform === 'win32' ? '.exe' : '';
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
  assert.equal(listed.get(`bin/garcon-cli-only/garcon-cli${extension}`), listed.get(`bin/garcon-cli${extension}`));
  for (const name of rustBundleBinaries) assert.ok(listed.has(`bin/${name}${extension}`), `bundle lacks ${name}`);
  assert.ok(listed.has('web/build/index.html'), 'bundle lacks its web build');
}

function environmentWithoutBun() {
  const bunName = `bun${extension}`;
  const PATH = (process.env.PATH ?? '').split(delimiter)
    .filter((directory) => directory && !existsSync(join(directory, bunName)))
    .join(delimiter);
  assert.equal(Bun.which('bun', { PATH }), null, 'the smoke PATH still resolves bun');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GARCON_')));
  return { ...env, PATH };
}

async function startController(env, root, controller) {
  const child = Bun.spawn([controller, '--port', '0', '--bind-address', '127.0.0.1',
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
  const timer = setTimeout(() => ready.reject(new Error(`garcon-controller did not start:\n${output}`)), 30_000);
  child.exited.then((code) => ready.reject(new Error(`garcon-controller exited (${code}) before it was ready:\n${output}`)));
  try {
    return { child, url: new URL(await ready.promise) };
  } finally {
    clearTimeout(timer);
  }
}

async function smokeControllerAndCli(env, installation) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-bundle-smoke-'));
  let server;
  try {
    await mkdir(join(root, 'projects'));
    let controller = binary('garcon-controller');
    if (installation !== 'complete') {
      const bin = join(root, 'bin');
      await mkdir(bin);
      controller = join(bin, `garcon-controller${extension}`);
      await copyFile(binary('garcon-controller'), controller);
      await copyFile(binary('garcon-executor'), join(bin, `garcon-executor${extension}`));
      if (installation === 'mismatched') {
        await copyFile(binary('garcon-cli'), join(bin, `garcon-monty-worker${extension}`));
      }
      env = { ...env, GARCON_WEB_BUILD_DIR: join(bundle, 'web/build') };
    }
    server = await startController(env, root, controller);
    const page = await fetch(server.url, { signal: AbortSignal.timeout(5_000) });
    assert.equal(page.status, 200);
    assert.match(page.headers.get('content-type') ?? '', /text\/html/);
    const immutable = join(bundle, 'web', 'build', '_app', 'immutable');
    const asset = (await readdir(immutable, { recursive: true, withFileTypes: true })).find((entry) => entry.isFile());
    assert.ok(asset, 'the web build has no immutable asset');
    const assetPath = relative(join(bundle, 'web', 'build'), join(asset.parentPath, asset.name)).split(sep).join('/');
    const served = await fetch(new URL(assetPath, server.url), { signal: AbortSignal.timeout(5_000) });
    assert.equal(served.status, 200, `${assetPath} was not served`);
    assert.deepEqual(new Uint8Array(await served.arrayBuffer()),
      new Uint8Array(await Bun.file(join(asset.parentPath, asset.name)).arrayBuffer()));

    const cli = Bun.spawnSync([binary('garcon-cli'), '--config-dir', join(root, 'config'), 'executor', 'list', '--json'],
      { env, cwd: root, stdout: 'pipe', stderr: 'pipe' });
    assert.equal(cli.exitCode, 0, cli.stderr.toString());
    const { executors } = JSON.parse(cli.stdout.toString());
    const local = executors.find((executor) => executor.id === 'local');
    assert.equal(local?.executorServices.scriptEvaluation, installation === 'complete');
    assert.equal(local?.availability, 'ready', cli.stdout.toString());
    console.log(`garcon-controller served ${assetPath} from the bundle with its managed Local worker ready, and garcon-cli listed its executors, without bun on PATH.`);
  } finally {
    if (server) {
      server.child.kill('SIGTERM');
      await server.child.exited;
    }
    await rm(root, { recursive: true, force: true });
  }
}

await verifyChecksums();
const env = environmentWithoutBun();
for (const installation of ['complete', 'missing', 'mismatched']) {
  await smokeControllerAndCli(env, installation);
}
const processes = Bun.spawnSync([process.execPath, join(import.meta.dir, 'smoke-rust-processes.js'), join(bundle, 'bin')],
  { env, stdout: 'inherit', stderr: 'inherit' });
if (processes.exitCode !== 0) throw new Error(`The controller and executor smoke failed (${processes.exitCode}).`);
console.log('The packaged controller, executor and CLI ran without bun on PATH.');
