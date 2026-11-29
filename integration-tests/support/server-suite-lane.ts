import { withWebSocketBackpressureLane } from './websocket-backpressure-lane.js';

export const SERVER_SUITE_TIMEOUT_MS = 30_000;

export function withServerSuiteLane<T>(
  files: readonly string[],
  env: NodeJS.ProcessEnv,
  run: (env: NodeJS.ProcessEnv) => Promise<T>,
): Promise<T> {
  return files.includes('tests/server/websocket-backpressure.test.ts')
    ? withWebSocketBackpressureLane(env, run)
    : run(env);
}
