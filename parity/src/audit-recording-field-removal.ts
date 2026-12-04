import { readFile, readdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { parseJunit, type JunitFailure } from '../compare-junit.js';
import { parseRemovalSpec, type RemovalSpec } from './check-recording-field-removal.js';
import { committedBlobs, recordingRoots, withGitBlobs } from './git-blobs.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { decodeTraceTests } from './trace-storage.js';
import { RAW_CAPTURE_PROOF, readRawCaptureEvidence } from './traces.js';
import { childPath, firstDifference, isObject, type Json } from './wildcard.js';

const own = (value: Json | undefined, path: readonly string[]) => {
  for (const key of path) {
    if (!isObject(value) || !Object.hasOwn(value, key)) return false;
    value = value[key];
  }
  return true;
};

const lines = (text: string): Json[] => text.trimEnd().split('\n').filter(Boolean).map(line => JSON.parse(line));
const groupFor = ({ chat, type }: RemovalSpec['frames'][number]) => JSON.stringify([chat, type]);
type CapturedFrame = { order: number; value: Json };
type Sockets = Map<string, CapturedFrame[]>;

// This never runs republication folding, legacy receive projection or suite allowances.
export function auditCapturedFrames(goldens: Record<string, Json>, records: Json[], spec: RemovalSpec) {
  const problems: string[] = [];
  const observed = new Map<string, Map<string, Sockets>>();
  const observedTitles = new Set<string>();
  let frames = 0;
  let responses = 0;
  for (const row of records) {
    if (!isObject(row) || typeof row.test !== 'string') throw new Error('malformed raw trace row');
    observedTitles.add(row.test);
    if (row.stream === 'http') {
      const result = auditHttpPayload(row.value, spec);
      responses += Number(result.selected);
      if (result.problem) problems.push(`${row.test} at $.http[${row.order}]${result.problem.slice(1)}: unexpected HTTP response field`);
    }
    if (row.stream !== 'broadcasts') continue;
    const shape = spec.frames.find(entry => row.group === groupFor(entry));
    if (!shape) {
      const wire = row.value;
      if (isObject(wire) && spec.frames.some(entry => entry.type === wire.type && entry.chat === (wire.chatId ?? null))) {
        problems.push(`${row.test} at $.broadcasts: selected wire frame is recorded in the wrong group`);
      }
      continue;
    }
    if (typeof row.socket !== 'number' || !Number.isSafeInteger(row.socket) || row.socket <= 0 || typeof row.order !== 'number'
      || !Number.isSafeInteger(row.order) || row.order < 0 || !isObject(row.value) || row.value.type !== shape.type) {
      problems.push(`${row.test} at $.broadcasts: invalid selected broadcast trace row`);
      continue;
    }
    const socket = String(row.socket);
    const group = groupFor(shape);
    const groups = observed.get(row.test) ?? new Map<string, Sockets>();
    const sockets = groups.get(group) ?? new Map<string, CapturedFrame[]>();
    const items = sockets.get(socket) ?? [];
    const path = childPath(childPath('$.broadcasts', group), socket);
    if (own(row.value, shape.field)) {
      problems.push(`${row.test} at ${shape.field.reduce<string>(childPath, childPath(path, items.length))}: selected field is still present on the wire`);
    }
    items.push({ order: row.order, value: row.value });
    sockets.set(socket, items);
    groups.set(group, sockets);
    observed.set(row.test, groups);
  }
  for (const [title, golden] of Object.entries(goldens)) {
    if (!observedTitles.has(title)) { problems.push(`${title} at $: no raw title`); continue; }
    for (const shape of spec.frames) {
      const group = groupFor(shape);
      const path = childPath('$.broadcasts', group);
      const value = isObject(golden) && isObject(golden.broadcasts) ? golden.broadcasts[group] : undefined;
      const expected = value === undefined ? {} : value;
      const actual = observed.get(title)?.get(group) ?? new Map<string, CapturedFrame[]>();
      if (!isObject(expected)) { problems.push(`${title} at ${path}: expected socket-indexed broadcasts`); continue; }
      for (const socket of new Set([...Object.keys(expected), ...actual.keys()])) {
        const at = childPath(path, socket);
        const got = actual.get(socket);
        const wanted = Object.hasOwn(expected, socket) ? expected[socket] : undefined;
        if (!got || !Array.isArray(wanted)) { problems.push(`${title} at ${at}: settings recipient differs`); continue; }
        const sorted = got.sort((a, b) => a.order - b.order);
        frames += sorted.length;
        if (sorted.some(({ order }, i) => i > 0 && order === sorted[i - 1]!.order)) {
          problems.push(`${title} at ${at}: duplicate receive ordinal`);
          continue;
        }
        if (wanted.length !== sorted.length) {
          problems.push(`${title} at ${at}.length: expected ${wanted.length}, got ${sorted.length}`);
          continue;
        }
        for (const [i, { value }] of sorted.entries()) {
          const field = childPath(at, i);
          // These version coordinates must be exact even if another leaf is a recorded wildcard.
          const version = (item: Json | undefined) => isObject(item) && isObject(item.settings) ? item.settings.version : undefined;
          const revision = version(wanted[i]);
          if (typeof revision !== 'number' || !Number.isSafeInteger(revision) || version(value) !== revision) {
            problems.push(`${title} at ${field}.settings.version: ordered revision differs`);
            continue;
          }
          if (own(wanted[i], shape.field)) {
            problems.push(`${title} at ${shape.field.reduce<string>(childPath, field)}: selected field is still present in the golden`);
            continue;
          }
          const difference = firstDifference(wanted[i], value, field);
          if (difference) problems.push(`${title} at ${difference.path}: projected payload differs`);
        }
      }
    }
  }
  const unrecordedTitles = [...observed.keys()].filter(title => !Object.hasOwn(goldens, title)).sort();
  return { frames, responses, unrecordedTitles, problems };
}

export function auditHttpPayload(value: Json | undefined, spec: RemovalSpec): { selected: boolean; problem?: string } {
  const request = isObject(value) && isObject(value.request) ? value.request : undefined;
  const shape = isObject(value) && request && spec.responses.find(entry =>
    request.method === entry.method && request.path === entry.path && value.status === entry.status);
  if (!shape || !isObject(value)) return { selected: false };
  if (!isObject(value.body) || value.body.kind !== 'json' || !isObject(value.body.value)) return { selected: true, problem: '$.body.value' };
  let parent: Json | undefined = value.body.value;
  let path = '$.body.value';
  for (const key of shape.field.slice(0, -1)) {
    path = childPath(path, key);
    parent = isObject(parent) && Object.hasOwn(parent, key) ? parent[key] : undefined;
    if (!isObject(parent)) return { selected: true, problem: path };
  }
  const field = shape.field.at(-1)!;
  return { selected: true, ...(own(parent, [field]) ? { problem: childPath(path, field) } : {}) };
}

async function verifiedCapture(directory: string, lane: Lane, stack: 'original' | 'rust'): Promise<string> {
  const proof: Json = JSON.parse(await readFile(join(directory, RAW_CAPTURE_PROOF), 'utf8'));
  const reports = (await readdir(directory, { withFileTypes: true })).filter(file => file.isFile() && file.name.endsWith('.xml'));
  if (!isObject(proof) || Object.hasOwn(proof, 'rejection') || reports.length !== 1) throw new Error('missing or rejected capture proof');
  const trace = join(directory, 'trace');
  const { xml, launchLog, traceFiles, digests } = await readRawCaptureEvidence(trace, join(directory, reports[0]!.name));
  if (traceFiles !== 1 || Object.entries(digests).some(([key, hash]) => proof[key] !== hash)) {
    throw new Error('trace/JUnit/launch inventory or digest mismatch');
  }
  const failures: JunitFailure[] = [];
  const outcomes = parseJunit(xml, failures);
  if (!/<\/testsuites>\s*$/.test(xml) || failures.length || ![...outcomes.values()].some(values => values.includes('pass'))) {
    throw new Error('incomplete or failing JUnit report');
  }
  const launches = new Set(launchLog.trimEnd().split('\n'));
  if ([...launches].some(label => ![`controller:${stack}`, `worker:${stack}`, `cli:${stack}`].includes(label))
    || !launches.has(`controller:${stack}`) || (lane !== 'local' && !launches.has(`worker:${stack}`))) {
    throw new Error('launch evidence does not match the lane and stack');
  }
  return trace;
}

async function auditLane(repo: string, head: string, raw: string, lane: Lane, stack: 'original' | 'rust', spec: RemovalSpec) {
  const prefix = `${recordingRoots.suites}${lane}/`;
  const files = committedBlobs(repo, head, [prefix]);
  const problems: string[] = [];
  const withoutGolden: { suite: string; titles: string[] }[] = [];
  let frames = 0;
  let responses = 0;
  let suites = 0;
  await withGitBlobs(repo, async read => {
    for (const [file, blob] of files) {
      const suite = file.slice(prefix.length, -5);
      try {
        const directory = join(raw, lane, suite, `${stack}-compare-${stack === 'original' ? 'left' : 'right'}`);
        const trace = await verifiedCapture(directory, lane, stack);
        const result = auditCapturedFrames(decodeTraceTests(await read(blob.oid)),
          lines(await readFile(join(trace, suite + '.jsonl'), 'utf8')), spec);
        problems.push(...result.problems.map(problem => `${file} :: ${problem}`));
        if (result.unrecordedTitles.length) withoutGolden.push({ suite, titles: result.unrecordedTitles });
        frames += result.frames;
        responses += result.responses;
        suites++;
      } catch (error) {
        problems.push(`${file} :: <capture> at $: ${error instanceof Error ? error.message : String(error)}`);
      }
    }
  });
  if (!suites || !frames) problems.push(`${lane}: no verified selected settings frames`);
  return { suites, frames, responses, withoutGolden, problems };
}

async function auditScenarioHttp(repo: string, head: string, path: string, spec: RemovalSpec) {
  const captures = new Map<string, Json>();
  const problems: string[] = [];
  for (const row of lines(await readFile(path, 'utf8'))) {
    if (!isObject(row) || typeof row.scenario !== 'string' || typeof row.case !== 'string') throw new Error('invalid HTTP capture row');
    const key = JSON.stringify([row.scenario, row.case]);
    if (!Object.hasOwn(row, 'value') || captures.has(key)) throw new Error(`missing or duplicate HTTP capture at ${key}`);
    captures.set(key, row.value!);
  }
  let responses = 0;
  const goldens = committedBlobs(repo, head, [recordingRoots.goldens]);
  await withGitBlobs(repo, async read => {
    for (const [file, blob] of goldens) {
      const document: Json = JSON.parse(await read(blob.oid));
      if (!isObject(document) || !Array.isArray(document.cases)) throw new Error(`invalid golden: ${file}`);
      for (const row of document.cases) {
        if (!isObject(row)) throw new Error(`invalid case: ${file}`);
        const wanted = auditHttpPayload(row.expected, spec);
        const key = JSON.stringify([document.scenario, row.name]);
        const got = captures.get(key);
        captures.delete(key);
        if (got === undefined) {
          if (wanted.selected) problems.push(`${file} :: ${row.name} at $.expected: missing HTTP capture`);
          continue;
        }
        const found = auditHttpPayload(got, spec);
        if (wanted.selected) responses++;
        if (wanted.problem || found.problem || wanted.selected !== found.selected
          || (wanted.selected && firstDifference((row.expected as { request: Json }).request, (got as { request: Json }).request))) {
          problems.push(`${file} :: ${row.name} at ${found.problem ?? wanted.problem ?? '$.request'}: HTTP capture differs`);
        }
      }
    }
  });
  for (const [key, capture] of captures) {
    if (auditHttpPayload(capture, spec).selected) problems.push(`${key} at $: selected HTTP capture has no committed case`);
  }
  if (!responses) problems.push('No selected HTTP scenario responses checked');
  return { responses, problems };
}

if (import.meta.main) {
  const usage = 'Usage: bun parity/src/audit-recording-field-removal.ts --shape FILE HEAD (--raw ROOT --lane LANE --stack original|rust | --http FILE)';
  try {
    const { positionals: [head, ...extra], values } = parseArgs({
      allowPositionals: true,
      options: { shape: { type: 'string' }, raw: { type: 'string' }, lane: { type: 'string' },
        stack: { type: 'string' }, http: { type: 'string' } },
    });
    if (!head || extra.length || !values.shape || Boolean(values.raw) === Boolean(values.http)) throw new Error(usage);
    const spec = parseRemovalSpec(JSON.parse(await readFile(values.shape, 'utf8')));
    const repo = resolve(import.meta.dir, '../..');
    const stack = values.stack;
    if (values.raw && (!values.lane || (stack !== 'original' && stack !== 'rust'))) throw new Error(usage);
    const { problems, ...summary } = values.http ? await auditScenarioHttp(repo, head, values.http, spec)
      : await auditLane(repo, head, values.raw!, parseLane(values.lane!), stack as 'original' | 'rust', spec);
    console.log(JSON.stringify(summary, null, 2));
    for (const problem of problems) console.error(problem);
    process.exitCode = Number(problems.length > 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
