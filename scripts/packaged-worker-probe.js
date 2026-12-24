import assert from 'node:assert/strict';
import { copyFile, mkdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { runCargo } from './rust-packaging.js';
import { repoRoot } from './web-build-cache.js';

const suffix = process.platform === 'win32' ? '.exe' : '';
const probe = resolve(repoRoot, process.env.CARGO_TARGET_DIR ?? 'target', 'smoke', `packaged_worker${suffix}`);

async function stageProbe() {
  const { output, exitCode } = await runCargo(['test', '--locked', '-p', 'garcon-eval-client',
    '--test', 'packaged_worker', '--no-run', '--message-format=json-render-diagnostics']);
  assert.equal(exitCode, 0, 'Could not compile the packaged worker probe');
  const artifacts = output.trim().split('\n').map(line => JSON.parse(line)).filter(message =>
    message.reason === 'compiler-artifact' && message.target.name === 'packaged_worker'
    && message.profile.test && message.executable);
  assert.equal(artifacts.length, 1, 'Expected one packaged worker probe');
  await mkdir(dirname(probe), { recursive: true });
  await copyFile(artifacts[0].executable, probe);
}

export async function smokePackagedWorker(host, root) {
  const result = Bun.spawnSync([probe, '--ignored', '--exact', 'packaged_worker'], {
    cwd: root, env: { ...process.env, PACKAGED_WORKER: resolve(host) },
    stdout: 'pipe', stderr: 'pipe', timeout: 90000,
  });
  const output = result.stdout.toString();
  assert.equal(result.exitCode, 0, output + result.stderr.toString());
  assert.match(output, /test result: ok[.] 1 passed; 0 failed;/, `Unexpected probe result for ${host}: ${output}`);
  console.log(`Verified evaluation, allocation failure, cleanup and replacement for ${host}`);
}

if (import.meta.main) await stageProbe();
