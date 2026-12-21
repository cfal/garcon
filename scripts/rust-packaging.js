import fs from 'node:fs/promises';
import path from 'node:path';
import { repoRoot } from './web-build-cache.js';

export const rustBundleBinaries = ['garcon-controller', 'garcon-executor', 'garcon-cli'];
export const serverPlatforms = [
  { suffix: 'linux-x86_64-glibc', target: 'x86_64-unknown-linux-gnu', libc: 'glibc' },
  { suffix: 'linux-x86_64-musl', target: 'x86_64-unknown-linux-musl', libc: 'musl' },
  { suffix: 'darwin-arm64', target: 'aarch64-apple-darwin' },
];
export const linuxLibcs = serverPlatforms.flatMap(({ libc }) => libc ? [libc] : []);
export const staticExecutorName = libc => `garcon-executor-linux-x86_64-${libc}`;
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

export async function verifyHostLicenses(binary, cwd) {
  const notices = await fs.readFile(path.join(repoRoot, 'THIRD_PARTY_NOTICES.txt'), 'utf8');
  const result = Bun.spawnSync([binary, '--licenses'], { cwd, timeout: 15000, stdout: 'pipe', stderr: 'pipe' });
  if (result.exitCode !== 0 || !notices.trim() || result.stdout.toString().trim() !== notices.trim()) {
    throw new Error(`Installed host notices differ: ${binary}`);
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

export async function buildSourceBinaries() {
  const metadata = await runCargo(['metadata', '--locked', '--no-deps', '--format-version=1']);
  if (metadata.exitCode !== 0) throw new Error('Could not read Rust workspace targets.');
  const names = requireRustBinaries(JSON.parse(metadata.output).packages, rustBundleBinaries);
  const { output, exitCode } = await runCargo([
    'build', '--locked', '--profile', 'release', '--message-format=json-render-diagnostics',
    ...names.flatMap((name) => ['--bin', name]),
  ]);
  if (exitCode !== 0) throw new Error('Rust executable build failed.');

  const executables = new Set();
  for (const line of output.trim().split('\n')) {
    const message = JSON.parse(line);
    if (message.reason === 'compiler-artifact' && message.executable
      && message.target.kind.includes('bin')) {
      executables.add(message.target.name);
    }
  }
  for (const name of names) {
    if (!executables.has(name)) throw new Error(`Cargo did not report an executable for ${name}.`);
  }
}
