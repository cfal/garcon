import type { GarconTestClient } from './garcon-client.js';

export async function withPingProbe<T>(client: GarconTestClient, workload: () => Promise<T>) {
  let stopped = false;
  let maxRoundTripMs = 0;
  let samples = 0;
  const probing = (async () => {
    while (!stopped) {
      const sentAt = performance.now();
      await client.ping({ trace: 'omit' });
      maxRoundTripMs = Math.max(maxRoundTripMs, performance.now() - sentAt);
      samples += 1;
      await Bun.sleep(25);
    }
    return null;
  })().catch((error: unknown) => ({ error }));

  let result: T;
  let probeFailure: Awaited<typeof probing>;
  try {
    result = await workload();
  } finally {
    stopped = true;
    probeFailure = await probing;
  }
  if (probeFailure) throw probeFailure.error;
  return { result, maxRoundTripMs, samples };
}
