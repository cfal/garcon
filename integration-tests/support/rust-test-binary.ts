import { accessSync, constants, statSync } from 'node:fs';
import { chmod, copyFile, rename, stat } from 'node:fs/promises';
import { resolve } from 'node:path';

export function requireRustTestBinary(repoRoot: string, override: string | undefined, name: string): string {
  const executable = process.platform === 'win32' ? `${name}.exe` : name;
  const path = resolve(repoRoot, override ?? resolve(repoRoot, process.env.CARGO_TARGET_DIR ?? 'target', 'release', executable));
  requireExecutable(path);
  return path;
}

function requireExecutable(path: string): void {
  try {
    if (!statSync(path).isFile()) throw new Error('Not a file');
    accessSync(path, constants.X_OK);
  } catch (cause) {
    throw new Error(
      `Rust test binary is missing or not executable: ${path}. Run cargo build --release -p garcon-controller -p garcon-executor -p garcon-cli.`,
      { cause },
    );
  }
}

export async function stageEvaluatorHost(source: string, destination: string) {
  await copyFile(source, destination, constants.COPYFILE_EXCL);
  return async function suspendSelfSpawn() {
    if (process.platform === 'win32') {
      const offline = destination + '.offline';
      await rename(destination, offline);
      return () => rename(offline, destination);
    }
    const mode = (await stat(destination)).mode & 0o777;
    await chmod(destination, mode & ~0o111);
    return () => chmod(destination, mode);
  };
}
