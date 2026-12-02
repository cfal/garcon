import { isTraceStringDigest, markTraceStringDigest, traceStringDigest, TRACE_STRING_LIMIT } from './trace-string-digest.js';
import { hasWildcard, isObject, type Json } from './wildcard.js';

const digestPathsKey = 'literalStringDigestPaths';
const payloadStreams = new Set(['broadcasts', 'replyPayloads', 'http', 'replies']);
const indentDepth = 12;

export function encodeTraceTests(tests: Record<string, Json>): Record<string, Json> {
  return Object.fromEntries(Object.entries(tests).map(([title, trace]) => {
    if (!isObject(trace)) return [title, trace];
    if (Object.hasOwn(trace, digestPathsKey)) throw new Error(`Reserved trace storage field in ${title}`);
    // Anchors use literal context to pair frames before the payload comparison.
    if (Array.isArray(trace.tokenAnchors) && trace.tokenAnchors.length) return [title, trace];
    const digests: Json[] = [];
    const path: (string | number)[] = [];
    function visit(value: Json): Json {
      if (isTraceStringDigest(value)) {
        digests.push([...path]);
        return value;
      }
      if (typeof value === 'string' && value.length > TRACE_STRING_LIMIT
        && !hasWildcard(value) && !value.includes('{{') && !value.includes('/claude-')) {
        digests.push([...path]);
        const digest = traceStringDigest(value);
        markTraceStringDigest(digest);
        return digest;
      }
      const descend = (key: number | string, child: Json) => {
        path.push(key);
        const result = visit(child);
        path.pop();
        return result;
      };
      if (Array.isArray(value)) return value.map((child, key) => descend(key, child));
      if (isObject(value)) return Object.fromEntries(Object.entries(value).map(([key, child]) => [key, descend(key, child)]));
      return value;
    }
    const stored = { ...trace };
    for (const stream of payloadStreams) {
      if (!Object.hasOwn(trace, stream)) continue;
      path[0] = stream;
      stored[stream] = visit(trace[stream]!);
    }
    if (digests.length) stored[digestPathsKey] = digests;
    return [title, stored];
  }));
}

export function decodeTraceTests(text: string): Record<string, Json> {
  const tests = JSON.parse(text) as Record<string, Json>;
  for (const [title, trace] of Object.entries(tests)) {
    if (!isObject(trace) || !Object.hasOwn(trace, digestPathsKey)) continue;
    const paths = trace[digestPathsKey];
    const invalid = () => new Error(`Invalid literal string digest paths in ${title}`);
    if (!Array.isArray(paths) || !paths.length) throw invalid();
    if (Array.isArray(trace.tokenAnchors) && trace.tokenAnchors.length) throw invalid();
    for (const path of paths) {
      if (!Array.isArray(path) || typeof path[0] !== 'string' || !payloadStreams.has(path[0])) throw invalid();
      let node: Json | undefined = trace;
      for (const part of path) {
        if (Array.isArray(node) && typeof part === 'number' && Number.isSafeInteger(part) && part >= 0) node = node[part];
        else if (isObject(node) && typeof part === 'string' && Object.hasOwn(node, part)) node = node[part];
        else throw invalid();
      }
      if (!isObject(node) || Object.keys(node).length !== 2 || typeof node.length !== 'number'
        || !Number.isSafeInteger(node.length) || node.length <= TRACE_STRING_LIMIT
        || typeof node.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(node.sha256)) throw invalid();
      // Only locations in the golden's storage metadata acquire digest semantics.
      markTraceStringDigest(node as { length: number; sha256: string });
    }
    delete trace[digestPathsKey];
  }
  return tests;
}

function formatJson(value: Json, depth: number): string {
  if (depth === indentDepth || isTraceStringDigest(value)) return JSON.stringify(value);
  const parent = '  '.repeat(depth);
  const indent = parent + '  ';
  if (Array.isArray(value) && value.length) {
    return `[\n${indent}${value.map(child => formatJson(child, depth + 1)).join(`,\n${indent}`)}\n${parent}]`;
  }
  if (isObject(value) && Object.keys(value).length) {
    const entries = Object.entries(value).map(([key, child]) => `${JSON.stringify(key)}: ${formatJson(child, depth + 1)}`);
    return `{\n${indent}${entries.join(`,\n${indent}`)}\n${parent}}`;
  }
  return JSON.stringify(value);
}

export function serializeTraceTests(tests: Record<string, Json>): string {
  return formatJson(encodeTraceTests(tests), 0) + '\n';
}
