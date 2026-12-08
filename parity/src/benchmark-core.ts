export const BENCHMARK_RAW_VERSION = 3;

export async function readPreviousBenchmark<T extends { version: number; metadata: unknown }>(
  path: string, metadata: unknown,
): Promise<T> {
  const previous = await Bun.file(path).json() as T;
  if (previous.version !== BENCHMARK_RAW_VERSION) throw new Error('Previous samples use an incompatible benchmark format');
  if (JSON.stringify(previous.metadata) !== JSON.stringify(metadata)) throw new Error('Previous samples use a different method or build');
  return previous;
}
