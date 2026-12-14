import { accessSync, constants, statSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

export function requireRustTestBinary(repoRoot: string, override: string | undefined, name: string): string {
  const executable = process.platform === 'win32' ? `${name}.exe` : name;
  const path = resolve(repoRoot, override ?? resolve(repoRoot, process.env.CARGO_TARGET_DIR ?? 'target', 'release', executable));
  requireExecutable(path);
  if (name === 'garcon-controller' || name === 'garcon-executor') {
    const worker = process.platform === 'win32' ? 'garcon-monty-worker.exe' : 'garcon-monty-worker';
    requireExecutable(resolve(dirname(path), worker));
  }
  return path;
}

function requireExecutable(path: string): void {
  try {
    if (!statSync(path).isFile()) throw new Error('Not a file');
    accessSync(path, constants.X_OK);
  } catch (cause) {
    throw new Error(
      `Rust test binary is missing or not executable: ${path}. Run cargo build --release -p garcon-controller -p garcon-executor -p garcon-cli -p garcon-monty-worker.`,
      { cause },
    );
  }
}
