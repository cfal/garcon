import fs from 'node:fs/promises';
import path from 'node:path';
import { repoRoot, webBuildDir } from './web-build-cache.js';

const roles = new Map([
  ['executor', 'garcon-executor'],
  ['controller', 'garcon-controller'],
  ['cli', 'garcon-cli'],
]);
const server = 'garcon-server';
const staticExecutorTarget = 'x86_64-unknown-linux-musl';
const staticExecutorName = 'garcon-executor-linux-x86_64-musl';
export const shippedRustProfile = 'dist';

export function rustLaunch(args, environment = process.env) {
  const standalone = roles.get(args[0]);
  return {
    binary: standalone ?? server,
    args: standalone ? args.slice(1) : args,
    env: environment,
  };
}

export function selectRustBinaries(packages, required, optional = []) {
  const hasBinary = (name) => packages.some((pkg) => pkg.name === name
    && pkg.targets.some((target) => target.name === name && target.kind.includes('bin')));
  for (const name of required) {
    if (!hasBinary(name)) throw new Error(`This checkout has no ${name} binary target.`);
  }
  return [...required, ...optional.filter(hasBinary)];
}

async function runCargo(args, env = process.env) {
  const child = Bun.spawn(['cargo', ...args], {
    cwd: path.join(repoRoot, 'rust'),
    env,
    stdout: 'pipe',
    stderr: 'inherit',
  });
  const output = await child.stdout.text();
  return { output, exitCode: await child.exited };
}

async function buildRustBinaries(required, optional, { profile, cargoArgs = [], env }) {
  const metadata = await runCargo(['metadata', '--locked', '--no-deps', '--format-version=1']);
  if (metadata.exitCode !== 0) throw new Error('Could not read Rust workspace targets.');
  const names = selectRustBinaries(JSON.parse(metadata.output).packages, required, optional);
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

export async function packageRust() {
  if (!(await fs.stat(path.join(webBuildDir, 'index.html')).catch(() => null))?.isFile()) {
    throw new Error('Missing web/build/index.html. Run "bun run build" first.');
  }
  const executables = await buildRustBinaries(
    [server, roles.get('executor'), roles.get('controller')],
    [roles.get('cli')],
    { profile: shippedRustProfile },
  );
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
    await fs.cp(webBuildDir, path.join(staging, 'web', 'build'), { recursive: true });
    await fs.rm(bundle, { recursive: true, force: true });
    await fs.rename(staging, bundle);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
  console.log(`Packaged ${[...executables.keys()].join(', ')} in ${bundle}.`);
}

export async function packageRustStaticExecutor() {
  if (process.platform !== 'linux' || process.arch !== 'x64') {
    throw new Error('The static executor build requires an x86-64 Linux build host.');
  }
  const executor = roles.get('executor');
  const executables = await buildRustBinaries([executor], [], {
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
    const hash = new Bun.CryptoHasher('sha256');
    for await (const chunk of Bun.file(binary).stream()) hash.update(chunk);
    await fs.writeFile(`${binary}.sha256`, `${hash.digest('hex')}  ${staticExecutorName}\n`);
    await fs.rm(bundle, { recursive: true, force: true });
    await fs.rename(staging, bundle);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
  console.log(`Packaged ${staticExecutorName} and its SHA-256 in ${bundle}.`);
}

export async function startRust({ binary, args, env }) {
  // A source launch rebuilds after every change, so it keeps the faster-linking release profile.
  const executables = await buildRustBinaries([binary], [], { profile: 'release' });
  const child = Bun.spawn([executables.get(binary), ...args], {
    env,
    stdin: 'inherit',
    stdout: 'inherit',
    stderr: 'inherit',
  });
  const forward = (signal) => {
    if (child.exitCode === null && child.signalCode === null) child.kill(signal);
  };
  process.on('SIGINT', forward);
  process.on('SIGTERM', forward);
  try {
    return await child.exited;
  } finally {
    process.off('SIGINT', forward);
    process.off('SIGTERM', forward);
  }
}

if (import.meta.main) await packageRust();
