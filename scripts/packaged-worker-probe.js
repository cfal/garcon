import assert from 'node:assert/strict';
import { copyFile, link, mkdir } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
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

export async function smokePackagedWorker(executor, worker, root) {
  const directory = join(root, 'worker-probe');
  await mkdir(directory);
  const driver = join(directory, basename(executor));
  const sibling = join(directory, basename(worker));
  await copyFile(probe, driver);
  try {
    await link(worker, sibling);
  } catch (error) {
    if (!['EXDEV', 'EPERM', 'ENOTSUP'].includes(error.code)) throw error;
    await copyFile(worker, sibling);
  }
  const result = Bun.spawnSync([driver, '--ignored', '--exact', 'packaged_worker'], {
    cwd: directory, env: { ...process.env, PACKAGED_WORKER: worker },
    stdout: 'pipe', stderr: 'pipe', timeout: 90000,
  });
  const output = result.stdout.toString();
  assert.equal(result.exitCode, 0, output + result.stderr.toString());
  assert.match(output, /test result: ok[.] 1 passed; 0 failed;/);
  console.log(`Verified evaluation, allocation failure, cleanup and replacement for ${worker}`);
}

if (import.meta.main) await stageProbe();
