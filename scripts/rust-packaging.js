import fs from 'node:fs/promises';
import path from 'node:path';
import { repoRoot } from './web-build-cache.js';

export const rustBundleBinaries = ['garcon-controller', 'garcon-executor', 'garcon-cli', 'garcon-monty-worker'];
export const linuxLibcs = ['glibc', 'musl'];
export const staticExecutorName = libc => `garcon-executor-linux-x86_64-${libc}`;
export const staticWorkerName = libc => `garcon-monty-worker-linux-x86_64-${libc}`;
export const staticBinaries = libc => [staticExecutorName(libc), staticWorkerName(libc)];
export const shippedRustProfile = 'dist';

export function requireRustBinaries(packages, names) {
  for (const name of names) {
    if (!packages.some((pkg) => pkg.name === name
      && pkg.targets.some((target) => target.name === name && target.kind.includes('bin')))) {
      throw new Error(`This checkout has no ${name} binary target.`);
    }
  }
  return names;
}

export async function verifyWorkerLicenses(binary, cwd) {
  const notices = await fs.readFile(path.join(repoRoot, 'THIRD_PARTY_NOTICES.txt'), 'utf8');
  const result = Bun.spawnSync([binary, '--licenses'], { cwd, timeout: 15000, stdout: 'pipe', stderr: 'pipe' });
  if (result.exitCode !== 0 || !notices.trim() || result.stdout.toString().trim() !== notices.trim()) {
    throw new Error(`Installed worker notices differ: ${binary}`);
  }
}

export async function sha256File(file) {
  const hash = new Bun.CryptoHasher('sha256');
  for await (const chunk of Bun.file(file).stream()) hash.update(chunk);
  return hash.digest('hex');
}

export async function runCargo(args) {
  const child = Bun.spawn(['cargo', ...args], {
    cwd: repoRoot,
    stdout: 'pipe',
    stderr: 'inherit',
  });
  const output = await child.stdout.text();
  return { output, exitCode: await child.exited };
}

async function buildRustBinaries(required, { profile, cargoArgs = [] }) {
  const metadata = await runCargo(['metadata', '--locked', '--no-deps', '--format-version=1']);
  if (metadata.exitCode !== 0) throw new Error('Could not read Rust workspace targets.');
  const names = requireRustBinaries(JSON.parse(metadata.output).packages, required);
  const { output, exitCode } = await runCargo([
    'build', '--locked', '--profile', profile, '--message-format=json-render-diagnostics',
    ...cargoArgs,
    ...names.flatMap((name) => ['--bin', name]),
  ]);
  if (exitCode !== 0) throw new Error('Rust executable build failed.');

  const executables = new Map();
  for (const line of output.trim().split('\n')) {
    const message = JSON.parse(line);
    if (message.reason === 'compiler-artifact' && message.executable
      && message.target.kind.includes('bin')) {
      executables.set(message.target.name, message.executable);
    }
  }
  return new Map(names.map((name) => {
    const executable = executables.get(name);
    if (!executable) throw new Error(`Cargo did not report an executable for ${name}.`);
    return [name, executable];
  }));
}

export async function stageRustTestWorker(profile) {
  const worker = 'garcon-monty-worker';
  const executables = await buildRustBinaries([worker], { profile, cargoArgs: ['--package', worker] });
  const executable = executables.get(worker);
  const destination = path.join(path.dirname(executable), 'deps', path.basename(executable));
  await fs.copyFile(executable, destination);
  await fs.chmod(destination, 0o755);
  await verifyWorkerLicenses(destination, path.dirname(destination));
  console.log(`Staged ${destination}`);
}

export async function buildSourceBinaries() {
  const executables = await buildRustBinaries(rustBundleBinaries, { profile: 'release' });
  await stageIsolatedCli(executables.get('garcon-cli'));
}

export async function stageIsolatedCli(cli) {
  const bin = path.dirname(cli);
  const isolated = path.join(bin, 'garcon-cli-only');
  await fs.mkdir(isolated, { recursive: true });
  if (!(await fs.lstat(isolated)).isDirectory()) throw new Error(`Expected a directory: ${isolated}`);
  const staging = await fs.mkdtemp(path.join(bin, '.cli-'));
  try {
    const name = path.basename(cli);
    const copy = path.join(staging, name);
    await fs.copyFile(cli, copy);
    await fs.rename(copy, path.join(isolated, name));
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  if (process.argv.length !== 3 || process.argv[2] !== '--source') throw new Error('Usage: bun scripts/rust-packaging.js --source');
  await buildSourceBinaries();
}
