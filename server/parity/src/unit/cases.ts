import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { childPath, isObject, mergeRecordings, wildcardPaths, type Json } from '../wildcard.js';
import { compareResult, firstOrderDifference, recordedErrorOutcome } from './comparison.js';

export const CASES_FILE = 'cases.jsonl';
export const MANIFEST_FILE = 'manifest.json';
// One case is one line. A larger argument or result is listed, not recorded.
export const MAX_CASE_BYTES = 1024 * 1024;

export interface NotCaptured {
  fn: string;
  // Whether the arguments or the outcome could not be encoded.
  where: 'args' | 'result';
  // JSON path of the first value that could not be encoded.
  path: string;
  type: string;
  // `file:line:column` of the test that made the call, when known.
  at: string | null;
  count: number;
}

// What the preload writes for one call: either the encoded call, or why it
// could not be encoded.
export type CaptureRecord =
  | { seq: number; fn: string; args: Json[]; result: Json }
  | { seq: number; fn: string; notCaptured: Omit<NotCaptured, 'fn' | 'count'> };

export interface Case {
  fn: string;
  args: Json[];
  result: Json;
  // `test`, `trap:<name>@<path>`, or `<inputs file>:<line>`.
  origin: string;
}

export interface RecordedCase extends Case {
  id: string;
}

// A guard keeps a trap variant of argument `argument` of calls to `fn` only
// when the original's `guard` accepts the value. The manifest also counts how
// many variants it dropped and kept, so a reviewer sees what is not recorded.
export interface Guard {
  fn: string;
  argument: number;
  // An export of the recorded module, or `<file>#<export>`.
  guard: string;
  // How many trap variants of that argument the guard rejected, and how many
  // it let through to the original.
  dropped: number;
  kept: number;
}

export type GuardSpec = Omit<Guard, 'dropped' | 'kept'>;

// An argument of calls to `fn` that reaches a port as JSON even when it is a
// number, declared with `--json`: the recorder makes no NaN and infinity trap
// for it, since JSON cannot carry them.
export interface JsonArgument {
  fn: string;
  argument: number;
}

export interface Manifest {
  // Repository-relative path of the recorded module.
  module: string;
  tests: string[];
  inputs: string | null;
  guards: Guard[];
  jsonArguments: JsonArgument[];
  instances?: true;
  // The Bun the original ran on while being recorded (ADR-026).
  bunVersion: string;
  cases: number;
  sha256: string;
  notCaptured: NotCaptured[];
}

export interface Merge {
  cases: Case[];
  notCaptured: NotCaptured[];
  // Every wildcard and every other run-to-run difference, for review.
  noise: string[];
}

// Merges the samples only if their result can replay both observations.
export function mergeResults(fn: string, first: Json | undefined, second: Json | undefined): Json {
  const path = '$.result';
  const identical = first !== undefined && JSON.stringify(first) === JSON.stringify(second);
  if (!identical) {
    if (first !== undefined && second !== undefined) {
      const before = recordedErrorOutcome(first);
      const after = recordedErrorOutcome(second);
      if (before !== after && (before === 'returned' || before === 'rejected' || after === 'returned' || after === 'rejected')) {
        throw new Error(`${fn}: Error outcome kind differs across recording runs at ${path}`);
      }
      const order = firstOrderDifference(first, second, path);
      if (order) throw new Error(`${fn}: Object key order differs across recording runs at ${order.path}`);
    }
    assertStableUnits(first, second, path);
  }
  const result = identical ? first : mergeRecordings(first, second, 'recorded');
  for (const [run, sample] of [['first', first], ['second', second]] as const) {
    if (sample === undefined) continue;
    const difference = compareResult(result, sample, path);
    if (difference) throw new Error(`${fn}: Merged result does not match the ${run} recording run at ${difference.path} (${difference.kind})`);
  }
  return result;
}

function assertStableUnits(first: Json | undefined, second: Json | undefined, path: string): void {
  if ((isObject(first) && first.$ === 'utf16') || (isObject(second) && second.$ === 'utf16')) {
    if (JSON.stringify(first) !== JSON.stringify(second)) throw new Error(`UTF-16 code units differ across runs at ${path}`);
    return;
  }
  if (Array.isArray(first) || Array.isArray(second)) {
    const a = Array.isArray(first) ? first : [];
    const b = Array.isArray(second) ? second : [];
    for (let i = 0; i < Math.max(a.length, b.length); i++) assertStableUnits(a[i], b[i], childPath(path, i));
  }
  if (isObject(first) || isObject(second)) {
    const a = isObject(first) ? first : {};
    const b = isObject(second) ? second : {};
    for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
      assertStableUnits(Object.hasOwn(a, key) ? a[key] : undefined, Object.hasOwn(b, key) ? b[key] : undefined, childPath(path, key));
    }
  }
}

export function callKey(fn: string, args: Json[]): string {
  return `${fn}\u0000${JSON.stringify(args)}`;
}

function preview(args: Json[]): string {
  const text = JSON.stringify(args);
  return text.length > 80 ? `${text.slice(0, 77)}...` : text;
}

// One call with the recorded results of every time the tests made it.
type Call = { fn: string; args: Json[]; results: Json[] };

function group(records: CaptureRecord[]): { calls: Map<string, Call>; notCaptured: Map<string, NotCaptured> } {
  const calls = new Map<string, Call>();
  const notCaptured = new Map<string, NotCaptured>();
  for (const record of [...records].sort((left, right) => left.seq - right.seq)) {
    if ('notCaptured' in record) {
      const { where, path, type, at } = record.notCaptured;
      const key = JSON.stringify([record.fn, where, path, type, at]);
      const entry = notCaptured.get(key) ?? { ...record.notCaptured, fn: record.fn, count: 0 };
      entry.count += 1;
      notCaptured.set(key, entry);
      continue;
    }
    const tooLarge = [['args', JSON.stringify(record.args)], ['result', JSON.stringify(record.result)]]
      .find(([, text]) => text.length > MAX_CASE_BYTES);
    const key = callKey(record.fn, record.args);
    if (tooLarge) {
      const entry = notCaptured.get(key) ?? {
        fn: record.fn,
        where: tooLarge[0] as 'args' | 'result',
        path: tooLarge[0] === 'args' ? '$.args' : '$.result',
        type: `more than ${MAX_CASE_BYTES} bytes encoded`,
        at: null,
        count: 0,
      };
      entry.count += 1;
      notCaptured.set(key, entry);
      continue;
    }
    const entry = calls.get(key) ?? { fn: record.fn, args: record.args, results: [] };
    entry.results.push(record.result);
    calls.set(key, entry);
  }
  return { calls, notCaptured };
}

// Merges the two recording runs of the tests. Calls with the same arguments
// are one case per distinct result; a result that differs between the runs
// becomes a wildcard.
export function mergeCaptured(first: CaptureRecord[], second: CaptureRecord[]): Merge {
  const left = group(first);
  const right = group(second);
  const cases: Case[] = [];
  const noise: string[] = [];
  for (const key of new Set([...left.calls.keys(), ...right.calls.keys()])) {
    const here = left.calls.get(key);
    const there = right.calls.get(key);
    const { fn, args } = (here ?? there)!;
    for (const [run, side] of [['first', here], ['second', there]] as const) {
      if (side && new Set(side.results.map((result) => JSON.stringify(result))).size > 1) {
        noise.push(`${fn}(${preview(args)}): different results for the same arguments within the ${run} run`);
      }
    }
    if (!here || !there) {
      noise.push(`${fn}(${preview(args)}): captured in the ${here ? 'first' : 'second'} run only; its result is a wildcard`);
    }
    const seen = new Set<string>();
    const length = Math.max(here?.results.length ?? 0, there?.results.length ?? 0);
    for (let index = 0; index < length; index += 1) {
      // Equal results are kept as recorded, in the original's key order.
      const result = mergeResults(fn, here?.results[index], there?.results[index]);
      const text = JSON.stringify(result);
      if (seen.has(text)) continue;
      seen.add(text);
      const wildcards = here && there ? wildcardPaths({ result }, '$') : [];
      if (wildcards.length > 0) noise.push(`${fn}(${preview(args)}): differs between runs at ${wildcards.join(', ')}`);
      cases.push({ fn, args, result, origin: 'test' });
    }
  }
  const notCaptured: NotCaptured[] = [];
  for (const key of new Set([...left.notCaptured.keys(), ...right.notCaptured.keys()])) {
    const here = left.notCaptured.get(key);
    const there = right.notCaptured.get(key);
    notCaptured.push({ ...(here ?? there)!, count: Math.max(here?.count ?? 0, there?.count ?? 0) });
  }
  return { cases, notCaptured, noise };
}

export async function writeCases(outDirectory: string, cases: RecordedCase[], manifest: Omit<Manifest, 'cases' | 'sha256'>): Promise<Manifest> {
  const legacy = cases.find(({ result }) => recordedErrorOutcome(result) === 'unrecorded');
  if (legacy) throw new Error(`Cannot write ${legacy.id}: Error outcome kind not recorded`);
  const text = cases.map((entry) => `${JSON.stringify({ id: entry.id, fn: entry.fn, args: entry.args, result: entry.result, origin: entry.origin })}\n`).join('');
  const sha256 = createHash('sha256').update(text).digest('hex');
  const written: Manifest = { ...manifest, cases: cases.length, sha256 };
  await mkdir(outDirectory, { recursive: true });
  await writeFile(join(outDirectory, CASES_FILE), text);
  await writeFile(join(outDirectory, MANIFEST_FILE), `${JSON.stringify(written, null, 2)}\n`);
  return written;
}

// Reads a recording and fails when the case file is not the one the manifest
// was written for.
export async function readCases(outDirectory: string): Promise<{ manifest: Manifest; cases: RecordedCase[] }> {
  let text: string;
  try {
    text = await readFile(join(outDirectory, CASES_FILE), 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
      throw new Error(`${outDirectory}/${CASES_FILE} not found; run \`bun server/parity/cli.ts unit record\`.`);
    }
    throw error;
  }
  const manifest = JSON.parse(await readFile(join(outDirectory, MANIFEST_FILE), 'utf8')) as Manifest;
  const sha256 = createHash('sha256').update(text).digest('hex');
  if (sha256 !== manifest.sha256) {
    throw new Error(`${outDirectory}/${CASES_FILE} is not the recorded file (sha256 ${sha256.slice(0, 12)}, manifest ${String(manifest.sha256).slice(0, 12)}). A case file is never edited by hand; record again.`);
  }
  const cases = text.split('\n').filter(Boolean).map((line): RecordedCase => {
    const entry = JSON.parse(line) as Partial<RecordedCase>;
    if (typeof entry.id !== 'string' || typeof entry.fn !== 'string' || !Array.isArray(entry.args) || entry.result === undefined) {
      throw new Error(`${outDirectory}/${CASES_FILE}: a malformed case: ${line.slice(0, 120)}`);
    }
    return entry as RecordedCase;
  });
  if (cases.length !== manifest.cases) {
    throw new Error(`${outDirectory}/${CASES_FILE}: ${cases.length} cases, manifest ${manifest.cases}`);
  }
  return { manifest, cases };
}

// The Bun a recording on disk was made with, as its manifest says. Null for a
// manifest made before the version was recorded and for no recording at all;
// reading the cases then reports what is missing.
export async function recordedBunVersion(outDirectory: string): Promise<string | null> {
  try {
    const { bunVersion } = JSON.parse(await readFile(join(outDirectory, MANIFEST_FILE), 'utf8')) as Partial<Manifest>;
    return bunVersion ?? null;
  } catch {
    return null;
  }
}
