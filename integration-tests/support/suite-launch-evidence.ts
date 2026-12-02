import { appendFileSync } from 'node:fs';
import { appendFile } from 'node:fs/promises';

export const SUITE_LAUNCH_LOG = 'GARCON_TEST_SUITE_LAUNCH_LOG';

type Role = 'controller' | 'worker' | 'cli';

function launchLine(role: Role, implementation: string): string {
  return `${role}:${implementation}\n`;
}

export async function recordSuiteLaunch(role: Role, implementation: string): Promise<void> {
  const path = process.env[SUITE_LAUNCH_LOG];
  if (path) await appendFile(path, launchLine(role, implementation));
}

export function recordSuiteLaunchSync(role: Role, implementation: string): void {
  const path = process.env[SUITE_LAUNCH_LOG];
  if (path) appendFileSync(path, launchLine(role, implementation));
}
