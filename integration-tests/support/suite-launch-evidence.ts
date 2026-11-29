import { appendFile } from 'node:fs/promises';

export const SUITE_LAUNCH_LOG = 'GARCON_TEST_SUITE_LAUNCH_LOG';

export async function recordSuiteLaunch(role: 'controller' | 'worker' | 'cli', implementation: string): Promise<void> {
  const path = process.env[SUITE_LAUNCH_LOG];
  if (path) await appendFile(path, `${role}:${implementation}\n`);
}
