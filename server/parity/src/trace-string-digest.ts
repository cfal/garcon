import { createHash } from 'node:crypto';

export const TRACE_STRING_LIMIT = 16_384;
export type TraceStringDigest = { length: number; sha256: string };

const decoded = new WeakSet<object>();

export function isTraceStringDigest(value: unknown): value is TraceStringDigest {
  return typeof value === 'object' && value !== null && decoded.has(value);
}

export function traceStringDigest(value: string): TraceStringDigest {
  // UTF-16 preserves every JS code unit, including unpaired surrogates.
  return { length: value.length, sha256: createHash('sha256').update(value, 'utf16le').digest('hex') };
}

export function markTraceStringDigest(value: TraceStringDigest): void {
  decoded.add(value);
}
