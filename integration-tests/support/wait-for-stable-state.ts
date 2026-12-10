import { withTimeout } from './deferred.js';

export async function waitForStableState<T>(
  description: string,
  read: () => Promise<T>,
  matches: (value: T) => boolean,
  { timeoutMs, intervalMs }: { timeoutMs: number; intervalMs: number },
): Promise<T> {
  const deadline = performance.now() + timeoutMs;
  let last: T | undefined;
  const diagnostic = () => `Timed out waiting for ${description}. Last value: ${JSON.stringify(last)}`;
  for (;;) {
    const remaining = deadline - performance.now();
    if (remaining <= 0) throw new Error(diagnostic());
    last = await withTimeout(read(), remaining, diagnostic);
    if (matches(last)) return last;
    await Bun.sleep(Math.min(intervalMs, Math.max(0, deadline - performance.now())));
  }
}
