import fs from 'node:fs/promises';
import path from 'node:path';
import { repoRoot, webBuildDir } from './web-build-cache.js';

const roles = new Map([
  ['executor', 'garcon-executor'],
  ['controller', 'garcon-controller'],
  ['cli', 'garcon-cli'],
]);
const server = 'garcon-server';

export function rustLaunch(args, environment = process.env) {
  const standalone = roles.get(args[0]);
  return {
    binary: standalone ?? server,
    args: standalone ? args.slice(1) : args,
    env: standalone ? environment : { ...environment, GARCON_RS_CONTROLLER: 'native' },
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

async function runCargo(args) {
  const child = Bun.spawn(['cargo', ...args], {
    cwd: path.join(repoRoot, 'rust'),
    stdout: 'pipe',
    stderr: 'inherit',
  });
  const output = await child.stdout.text();
  return { output, exitCode: await child.exited };
}

async function buildRustBinaries(required, optional) {
  const metadata = await runCargo(['metadata', '--locked', '--no-deps', '--format-version=1']);
  if (metadata.exitCode !== 0) throw new Error('Could not read Rust workspace targets.');
  const names = selectRustBinaries(JSON.parse(metadata.output).packages, required, optional);
  const { output, exitCode } = await runCargo([
    'build', '--locked', '--release', '--message-format=json-render-diagnostics',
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

export async function packageRust() {
  if (!(await fs.stat(path.join(webBuildDir, 'index.html')).catch(() => null))?.isFile()) {
    throw new Error('Missing web/build/index.html. Run "bun run build" first.');
  }
  const executables = await buildRustBinaries(
    [server, roles.get('executor'), roles.get('controller')],
    [roles.get('cli')],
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

export async function startRust({ binary, args, env }) {
  const executables = await buildRustBinaries([binary]);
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
