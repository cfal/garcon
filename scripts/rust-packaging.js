import fs from 'node:fs/promises';
import path from 'node:path';
import { repoRoot, webBuildDir, webBuildMarker } from './web-build-cache.js';

export const rustBundleBinaries = ['garcon-controller', 'garcon-executor', 'garcon-cli'];
const executor = 'garcon-executor';
const staticExecutorTarget = 'x86_64-unknown-linux-musl';
export const staticExecutorName = 'garcon-executor-linux-x86_64-musl';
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

export async function sha256File(file) {
  const hash = new Bun.CryptoHasher('sha256');
  for await (const chunk of Bun.file(file).stream()) hash.update(chunk);
  return hash.digest('hex');
}

export async function writeBundleChecksums(root) {
  const files = (await fs.readdir(root, { recursive: true, withFileTypes: true }))
    .filter((entry) => entry.isFile())
    .map((entry) => path.relative(root, path.join(entry.parentPath, entry.name)).split(path.sep).join('/'))
    .sort();
  const lines = [];
  for (const file of files) lines.push(`${await sha256File(path.join(root, file))}  ${file}\n`);
  await fs.writeFile(path.join(root, 'SHA256SUMS'), lines.join(''));
}

async function runCargo(args, env = process.env) {
  const child = Bun.spawn(['cargo', ...args], {
    cwd: repoRoot,
    env,
    stdout: 'pipe',
    stderr: 'inherit',
  });
  const output = await child.stdout.text();
  return { output, exitCode: await child.exited };
}

async function buildRustBinaries(required, { profile, cargoArgs = [], env }) {
  const metadata = await runCargo(['metadata', '--locked', '--no-deps', '--format-version=1']);
  if (metadata.exitCode !== 0) throw new Error('Could not read Rust workspace targets.');
  const names = requireRustBinaries(JSON.parse(metadata.output).packages, required);
  const { output, exitCode } = await runCargo([
    'build', '--locked', '--profile', profile, '--message-format=json-render-diagnostics',
    ...cargoArgs,
    ...names.flatMap((name) => ['--bin', name]),
  ], env);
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

async function stageBundle({ withWebBuild }) {
  if (withWebBuild && !(await fs.stat(path.join(webBuildDir, 'index.html')).catch(() => null))?.isFile()) {
    throw new Error('Missing web/build/index.html. Run "bun run build" first.');
  }
  const executables = await buildRustBinaries(rustBundleBinaries, { profile: shippedRustProfile });
  const dist = path.join(repoRoot, 'dist');
  await fs.mkdir(dist, { recursive: true });
  const staging = await fs.mkdtemp(path.join(dist, '.rust-'));
  const bundle = path.join(dist, 'rust');
  try {
    const bin = path.join(staging, 'bin');
    await fs.mkdir(bin);
    for (const executable of executables.values()) {
      await fs.copyFile(executable, path.join(bin, path.basename(executable)));
    }
    const cli = executables.get('garcon-cli');
    await stageIsolatedCli(path.join(bin, path.basename(cli)));
    if (withWebBuild) {
      await fs.cp(webBuildDir, path.join(staging, 'web', 'build'),
        { recursive: true, filter: (source) => source !== webBuildMarker });
      await writeBundleChecksums(staging);
    }
    await fs.rm(bundle, { recursive: true, force: true });
    await fs.rename(staging, bundle);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
  console.log(`Packaged ${[...executables.keys()].join(', ')} in ${bundle}.`);
}

export function packageRust() {
  return stageBundle({ withWebBuild: true });
}

export function packageRustBinaries() {
  return stageBundle({ withWebBuild: false });
}

export async function packageRustStaticExecutor() {
  if (process.platform !== 'linux' || process.arch !== 'x64') {
    throw new Error('The static executor build requires an x86-64 Linux build host.');
  }
  const executables = await buildRustBinaries([executor], {
    profile: shippedRustProfile,
    cargoArgs: ['--package', executor, '--target', staticExecutorTarget],
    env: {
      ...process.env,
      CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER: process.env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER ?? 'musl-gcc',
      CC_x86_64_unknown_linux_musl: process.env.CC_x86_64_unknown_linux_musl ?? 'musl-gcc',
    },
  });
  const dist = path.join(repoRoot, 'dist');
  await fs.mkdir(dist, { recursive: true });
  const staging = await fs.mkdtemp(path.join(dist, '.rust-static-executor-'));
  const bundle = path.join(dist, 'rust-static-executor');
  try {
    const binary = path.join(staging, staticExecutorName);
    await fs.copyFile(executables.get(executor), binary);
    await fs.chmod(binary, 0o755);
    await fs.writeFile(`${binary}.sha256`, `${await sha256File(binary)}  ${staticExecutorName}\n`);
    await fs.rm(bundle, { recursive: true, force: true });
    await fs.rename(staging, bundle);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
  console.log(`Packaged ${staticExecutorName} and its SHA-256 in ${bundle}.`);
}

if (import.meta.main) {
  const [mode, ...extra] = Bun.argv.slice(2);
  if (extra.length || ![undefined, '--binaries-only', '--source'].includes(mode)) {
    throw new Error('Usage: bun scripts/rust-packaging.js [--binaries-only | --source]');
  }
  if (mode === '--source') {
    const executables = await buildRustBinaries(rustBundleBinaries, { profile: 'release' });
    await stageIsolatedCli(executables.get('garcon-cli'));
  } else {
    await (mode ? packageRustBinaries() : packageRust());
  }
}
