import { realpath } from 'node:fs/promises';
import { basename, delimiter, join } from 'node:path';
import { isolatedEnvironment } from '../../../integration-tests/support/garcon-process.js';

const recordedShell = '/usr/bin/sh';
type ShellResolver = (cwd: string, path: string) => Promise<{ command?: string; target?: string }>;

export function suitePath(cwd: string, inherited: string | undefined): string {
  // Bun package scripts in CI put workspace executables ahead of the inherited PATH.
  return [join(cwd, 'node_modules', '.bin'), inherited].filter(Boolean).join(delimiter);
}

const resolveShell: ShellResolver = async (cwd, path) => {
  const result = Bun.spawnSync([recordedShell, '-c', 'command -v sh'], {
    cwd, env: { ...process.env, PATH: path }, stdin: 'ignore', stdout: 'pipe', stderr: 'ignore',
  });
  const command = result.success ? result.stdout.toString().trim() || undefined : undefined;
  const target = command === recordedShell ? await realpath(command).catch(() => undefined) : undefined;
  return { command, target };
};

export async function assertSuiteShell(cwd: string, resolver: ShellResolver = resolveShell): Promise<void> {
  const requirement = `Shell setup: command -v sh must be ${recordedShell} resolving to dash`;
  for (const path of new Set([suitePath(cwd, process.env.PATH), isolatedEnvironment(cwd).PATH!])) {
    let found: Awaited<ReturnType<ShellResolver>>;
    try {
      found = await resolver(cwd, path);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(`${requirement}; lookup failed: ${JSON.stringify(message)}.`);
    }
    if (found.command !== recordedShell || !found.target || basename(found.target) !== 'dash') {
      const command = found.command ? JSON.stringify(found.command) : '(not found)';
      const target = found.target ? ` resolving to ${JSON.stringify(found.target)}` : '';
      throw new Error(`${requirement}; found ${command}${target}.`);
    }
  }
}
