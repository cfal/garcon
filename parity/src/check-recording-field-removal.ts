import { lstat, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { findNodeAtLocation, parseTree } from 'jsonc-parser';
import { committedBlobs, recordingRoots, withGitBlobs } from './git-blobs.js';
import { assertScenario, DISK_SNAPSHOT, type ScenarioStep } from './scenario.js';
import { laneBackends } from './suite-lanes.js';
import { compareTraces } from './traces.js';
import { expandTraps } from './traps.js';
import { childPath, isObject, parseJsonPath, type Json } from './wildcard.js';

interface FrameShape {
  chat: string | null;
  type: string;
  field: string[];
}

interface ResponseShape {
  method: string;
  path: string;
  status: number;
  field: string[];
  unrecorded?: true;
}

export interface RemovalSpec {
  frames: FrameShape[];
  responses: ResponseShape[];
}

type ObjectValue = Record<string, Json>;
type Location = { case: string; path: string };
type Problem = Location & { file: string; reason: string };
type ReceiveMove = Location & { file: string; positions: number[] };
type RemovalSite = Location & { parts: (string | number)[] };
type Removed = RemovalSite & { offset: number; text: string };
export type RemovalInventory = Record<string, Removed[]>;
type Counts = { files: number; cases: number; frames: number; responses: number };

const { suites: SUITES, goldens: GOLDENS, scenarios: SCENARIOS, policies } = recordingRoots;
const fileLocation = { case: '<file>', path: '$' };
const owns = (obj: ObjectValue, key: string) => Object.hasOwn(obj, key) ? obj[key] : undefined;

export function parseRemovalSpec(value: Json): RemovalSpec {
  const invalid = (shape: string) => new Error(`Invalid removal shape: ${shape}`);
  const fieldPath = (field: Json | undefined): field is string[] => Array.isArray(field) && field.length > 0
    && field.every(part => typeof part === 'string' && part.length > 0);
  if (!isObject(value) || Object.keys(value).length !== 2 || !Array.isArray(value.frames)
    || !Array.isArray(value.responses) || value.frames.length + value.responses.length === 0) throw invalid('expected frames and responses');
  const frames = value.frames.map((frame, i) => {
    if (!isObject(frame) || Object.keys(frame).length !== 3 || (frame.chat !== null && typeof frame.chat !== 'string')
      || typeof frame.type !== 'string'
      || !frame.type || !fieldPath(frame.field)) throw invalid(`frames[${i}]`);
    return { chat: frame.chat, type: frame.type, field: frame.field };
  });
  const responses = value.responses.map((response, i) => {
    if (!isObject(response) || Object.keys(response).length !== (response.unrecorded === true ? 5 : 4) || typeof response.method !== 'string'
      || !/^[A-Z]+$/.test(response.method) || typeof response.path !== 'string' || !response.path.startsWith('/')
      || typeof response.status !== 'number' || !Number.isInteger(response.status) || response.status < 100
      || response.status > 599 || !fieldPath(response.field)) throw invalid(`responses[${i}]`);
    return { method: response.method, path: response.path, status: response.status, field: response.field,
      ...(response.unrecorded === true ? { unrecorded: true as const } : {}) };
  });
  const responseKeys = responses.map(({ method, path, status }) => JSON.stringify([method, path, status]));
  if (new Set(frames.map(frame => JSON.stringify([frame.chat, frame.type]))).size !== frames.length
    || new Set(responseKeys).size !== responses.length) {
    throw invalid('duplicate selector');
  }
  return { frames, responses };
}

type Case = { value: Json; path: string };
interface Recording {
  document: ObjectValue;
  cases: Map<string, Case>;
}

function readRecording(text: string, scenario: boolean): Recording {
  const document: Json = JSON.parse(text);
  if (!isObject(document)) throw new Error('expected a recording object');
  if (!scenario) return { document, cases: new Map(Object.entries(document).map(([name, value]) => [name, { value, path: '$' }])) };
  if (typeof document.scenario !== 'string' || !Array.isArray(document.cases)) throw new Error('expected scenario cases');
  const cases = new Map<string, Case>();
  for (const [index, value] of document.cases.entries()) {
    if (!isObject(value) || typeof value.name !== 'string' || !Object.hasOwn(value, 'expected') || cases.has(value.name)) {
      throw new Error(`invalid or duplicate case at $.cases[${index}]: ${isObject(value) ? JSON.stringify(value.name) : '<invalid case>'}`);
    }
    cases.set(value.name, { value, path: `$.cases[${index}]` });
  }
  return { document, cases };
}

function joinScenario(file: string, golden: Recording, text: string): Map<string, ScenarioStep> {
  const definition: unknown = JSON.parse(text);
  assertScenario(definition, file);
  if (file !== `${SCENARIOS}${definition.name}.json` || definition.name !== golden.document.scenario) {
    throw new Error(`${file}: scenario name does not match its golden at $.scenario`);
  }
  const steps = new Map<string, ScenarioStep>();
  for (const step of expandTraps(definition)) {
    if (steps.has(step.name)) throw new Error(`${file} :: ${step.name} at $.steps: ambiguous expanded request`);
    steps.set(step.name, step);
  }
  for (const name of golden.cases.keys()) {
    if (name !== DISK_SNAPSHOT && !steps.has(name)) throw new Error(`${file} :: ${name} at $.steps: no expanded case`);
  }
  for (const name of [...steps.keys(), DISK_SNAPSHOT]) {
    if (!golden.cases.has(name)) throw new Error(`${file} :: ${name} at $.cases: expanded case has no base recording`);
  }
  return steps;
}

function removeField(value: Json, field: readonly string[], path: string): string | undefined {
  for (const part of field.slice(0, -1)) {
    value = isObject(value) ? owns(value, part) ?? null : null;
    path = childPath(path, part);
  }
  const key = field.at(-1)!;
  if (!isObject(value) || !Object.hasOwn(value, key)) return;
  delete value[key];
  return childPath(path, key);
}

function project(recording: Recording, steps: ReadonlyMap<string, ScenarioStep> | undefined, spec: RemovalSpec,
  hit: (shape: FrameShape | ResponseShape) => void, report: (reason: string, location: Location) => void) {
  const counts: Counts = { files: 0, cases: 0, frames: 0, responses: 0 };
  const sites: RemovalSite[] = [];
  for (const [name, { value, path }] of recording.cases) {
    if (!isObject(value)) continue;
    const initial = counts.frames + counts.responses;
    const remove = (item: Json, shape: FrameShape | ResponseShape, kind: 'frames' | 'responses', at: string) => {
      const location = removeField(item, shape.field, at);
      if (!location) {
        report('selected field missing in base response or frame', { case: name, path: shape.field.reduce<string>(childPath, at) });
        return;
      }
      counts[kind]++;
      hit(shape);
      sites.push({ case: name, path: location, parts: [...(steps ? [] : [name]), ...parseJsonPath(location)] });
    };
    const frames = (items: Json | undefined, at: string, groupShape?: FrameShape) => {
      if (!Array.isArray(items)) {
        if (groupShape) report('selected broadcast track is not an array', { case: name, path: at });
        return;
      }
      for (const [i, frame] of items.entries()) {
        if (groupShape && (!isObject(frame) || frame.type !== groupShape.type)) {
          report('frame does not match selected broadcast type', { case: name, path: childPath(at, i) });
          continue;
        }
        if (!isObject(frame)) continue;
        const shape = groupShape ?? spec.frames.find(entry => entry.type === frame.type && entry.chat === (frame.chatId ?? null));
        if (shape && shape.type === frame.type) remove(frame, shape, 'frames', childPath(at, i));
      }
    };
    if (steps) {
      const step = steps.get(name);
      const http = step?.http;
      if (!http) {
        if (step?.ws && isObject(value.expected)) frames(value.expected.frames, `${path}.expected.frames`);
      } else {
        const at = `${path}.expected`;
        const recorded = isObject(value.expected) ? value.expected : {};
        const request = isObject(recorded.request) ? recorded.request : {};
        const literalPath = http.originPath ?? http.path ?? '/';
        const matches = (method: Json | undefined, path: Json | undefined) => spec.responses.find(entry =>
          entry.method === method && entry.path === path);
        const wanted = matches(http.method, literalPath);
        if (wanted || matches(request.method, request.path)) {
          if (request.method !== http.method || request.path !== literalPath) {
            report('recorded request does not match the expanded step', {
              case: name, path: `${at}.request.${request.method !== http.method ? 'method' : 'path'}`,
            });
          } else {
            const shape = spec.responses.find(entry => entry.method === http.method && entry.path === literalPath && entry.status === recorded.status);
            if (shape && (!isObject(recorded.body) || recorded.body.kind !== 'json')) {
              report('selected response is not JSON', { case: name, path: `${at}.body.kind` });
            } else if (shape && isObject(recorded.body)) {
              remove(recorded.body.value ?? null, shape, 'responses', `${at}.body.value`);
            }
          }
        }
      }
    } else {
      if (isObject(value.broadcasts)) {
        // Suite broadcasts are keyed by JSON [chat, type], with or without a socket dimension.
        for (const [group, sockets] of Object.entries(value.broadcasts)) {
          const shape = spec.frames.find(entry => group === JSON.stringify([entry.chat, entry.type]));
          if (!shape) continue;
          const at = childPath('$.broadcasts', group);
          if (isObject(sockets)) {
            for (const [id, items] of Object.entries(sockets)) frames(items, childPath(at, id), shape);
          } else frames(sockets, at, shape);
        }
      }
      if (Array.isArray(value.http) && value.http.some(item => isObject(item) && isObject(item.request)
        && spec.responses.some(shape => isObject(item.request) && shape.method === item.request.method
          && shape.path === item.request.path && shape.status === item.status))) {
        report('HTTP response cannot be joined to an expanded scenario step', { case: name, path: '$.http' });
      }
    }
    counts.cases += Number(counts.frames + counts.responses !== initial);
  }
  counts.files = Number(sites.length > 0);
  return { counts, sites };
}

// Unlike replay comparison, a recording rewrite cannot interpret a wildcard, token or digest.
function literalDifference(left: Json | undefined, right: Json | undefined, path = '$'): string | undefined {
  if (Object.is(left, right)) return;
  if (Array.isArray(left) && Array.isArray(right)) {
    if (left.length !== right.length) return `${path}.length`;
    for (let i = 0; i < left.length; i++) {
      const diff = literalDifference(left[i], right[i], childPath(path, i));
      if (diff) return diff;
    }
    return;
  }
  if (isObject(left) && isObject(right)) {
    const a = Object.keys(left);
    const b = Object.keys(right);
    for (const key of new Set([...a, ...b])) {
      const diff = literalDifference(owns(left, key), owns(right, key), childPath(path, key));
      if (diff) return diff;
    }
    return a.some((key, i) => key !== b[i]) ? path : undefined;
  }
  return path;
}

function advisoryInterleaving(suite: string, title: string, expected: Json, actual: Json) {
  if (!isObject(expected) || !isObject(actual) || !isObject(expected.receiveOrder) || !isObject(actual.receiveOrder)) return false;
  const inventory = (receives: ObjectValue) => Object.fromEntries(Object.entries(receives).map(([socket, events]) =>
    [socket, Array.isArray(events) ? events.map(event => JSON.stringify(event)).sort() : events]));
  if (literalDifference(inventory(expected.receiveOrder), inventory(actual.receiveOrder))) return false;
  const result = compareTraces(new Map([[suite, { [title]: expected }]]), new Map([[suite, { [title]: actual }]]));
  return result.total === 1 && !result.problems.length && !result.stale.length && result.receiveOrder.length === 1
    && result.receiveOrder[0]?.kind === 'accepted interleaving';
}

function differences(file: string, before: Recording, after: Recording, moves: ReceiveMove[], suite?: string): Problem[] {
  const problems: Problem[] = [];
  const a = [...before.cases.keys()];
  const b = [...after.cases.keys()];
  for (const name of new Set([...a, ...b])) {
    const left = before.cases.get(name);
    const right = after.cases.get(name);
    if (!left || !right) {
      problems.push({ file, case: name, path: (left ?? right)!.path, reason: left ? 'case removed' : 'case added' });
      continue;
    }
    const path = literalDifference(left.value, right.value, left.path);
    if (!path) continue;
    if (suite && isObject(left.value) && isObject(right.value)
      && !literalDifference({ ...left.value, receiveOrder: right.value.receiveOrder! }, right.value)
      && advisoryInterleaving(suite, name, left.value, right.value)) {
      const l = left.value.receiveOrder as ObjectValue;
      const r = right.value.receiveOrder as ObjectValue;
      for (const [socket, tuples] of Object.entries(l)) {
        if (!Array.isArray(tuples)) continue;
        const positions = tuples.flatMap((tuple, i) => literalDifference(tuple, (r[socket] as Json[])[i]) ? [i] : []);
        if (positions.length) moves.push({ file, case: name, path: childPath('$.receiveOrder', socket), positions });
      }
      continue;
    }
    problems.push({ file, case: name, path, reason: 'unexpected recording difference' });
  }
  if (problems.length) return problems;
  if (a.some((name, i) => name !== b[i])) {
    return [{ file, case: a.find((name, i) => name !== b[i])!, path: '$', reason: 'case order changed' }];
  }
  if (!suite) {
    const path = literalDifference({ ...before.document, cases: [] }, { ...after.document, cases: [] });
    if (path) return [{ file, ...fileLocation, path, reason: 'scenario metadata changed' }];
  }
  return problems;
}

function subtract(text: string, sites: RemovalSite[]): { expected: string; removed: Removed[] } {
  const tree = parseTree(text);
  if (!tree) throw new Error('invalid recording JSON');
  const spans = sites.map(site => {
    const property = findNodeAtLocation(tree, site.parts)?.parent;
    const siblings = property?.parent?.children;
    if (!property || property.type !== 'property' || !siblings) throw new Error(`${site.case} at ${site.path}: not an object property`);
    const index = siblings.indexOf(property);
    if (index < 0 || siblings.filter(node => node.children?.[0]?.value === site.parts.at(-1)).length !== 1) {
      throw new Error(`${site.case} at ${site.path}: ambiguous property`);
    }
    const prior = siblings[index - 1];
    return { site, start: prior ? prior.offset + prior.length : property.offset,
      end: !prior && siblings[1] ? siblings[1].offset : property.offset + property.length };
  }).sort((a, b) => a.start - b.start);
  let expected = '';
  let offset = 0;
  const removed: Removed[] = [];
  for (const { site, start, end } of spans) {
    if (start < offset) throw new Error(`${site.case} at ${site.path}: overlapping removal`);
    expected += text.slice(offset, start);
    removed.push({ ...site, offset: expected.length, text: text.slice(start, end) });
    offset = end;
  }
  return { expected: expected + text.slice(offset), removed };
}

function policyLocation(before: string, after: string, file: string): Location {
  if (!file.endsWith('.json')) {
    const lines = after.split('\n');
    const index = before.split('\n').findIndex((line, i) => line !== lines[i]);
    return { ...fileLocation, path: `line ${index < 0 ? before.split('\n').length + 1 : index + 1}` };
  }
  const left: Json = JSON.parse(before);
  const right: Json = JSON.parse(after);
  let path = literalDifference(left, right) ?? '$';
  if (path === '$.length' && Array.isArray(left) && Array.isArray(right)) {
    const at = left.findIndex((entry, index) => literalDifference(entry, right[index]));
    path = childPath('$', at === -1 ? left.length : at);
  }
  const index = /^\$\[(\d+)\]/.exec(path)?.[1];
  const candidate = index === undefined ? undefined : (Array.isArray(left) ? left[Number(index)] : undefined)
    ?? (Array.isArray(right) ? right[Number(index)] : undefined);
  const name = isObject(candidate) ? candidate.case ?? candidate.test ?? candidate.suite : undefined;
  return { case: typeof name === 'string' ? name : fileLocation.case, path };
}

export async function checkRecordingRemoval(repo: string, base: string, head: string | undefined, spec: RemovalSpec,
  emit?: (file: string, text: string, removed: Removed[]) => Promise<void>) {
  const start = performance.now();
  const roots = [SUITES, GOLDENS, SCENARIOS, ...policies];
  const before = committedBlobs(repo, base, roots);
  const after = head === undefined ? before : committedBlobs(repo, head, roots);
  const problems: Problem[] = [];
  const receiveMoves: ReceiveMove[] = [];
  const counts = Object.fromEntries([...Object.keys(laneBackends), 'scenario'].map(lane =>
    [lane, { files: 0, cases: 0, frames: 0, responses: 0 }]));
  const used = new Map<FrameShape | ResponseShape, number>();
  let examined = 0;
  await withGitBlobs(repo, async read => {
    for (const file of new Set([...before.keys(), ...after.keys()])) {
      const a = before.get(file);
      const b = after.get(file);
      const report = (reason: string, location = fileLocation) => problems.push({ file, ...location, reason });
      if (!a || !b) { report(a ? 'file removed' : 'file added'); continue; }
      if (a.mode !== b.mode || a.mode !== '100644') { report('not an unchanged regular file mode'); continue; }
      const changed = a.oid !== b.oid;
      try {
        if (policies.includes(file) || file.startsWith(SCENARIOS)) {
          if (changed) report(file.startsWith(SCENARIOS) ? 'scenario definition changed' : 'exclusion or allowance file changed',
            policyLocation(await read(a.oid), await read(b.oid), file));
          if (file.startsWith(SCENARIOS) && !before.has(GOLDENS + file.slice(SCENARIOS.length))) report('scenario definition has no base golden');
          continue;
        }
        const scenario = file.startsWith(GOLDENS);
        const [lane, ...suite] = file.slice(SUITES.length).split('/');
        const cell = counts[scenario ? 'scenario' : lane!];
        if (!file.endsWith('.json') || !cell || (!scenario && (!Object.hasOwn(laneBackends, lane!) || !suite.length))) {
          report('unrecognized recording path');
          continue;
        }
        examined++;
        const baseText = await read(a.oid);
        const original = readRecording(baseText, scenario);
        const definitionFile = SCENARIOS + file.slice(GOLDENS.length);
        const definition = scenario ? before.get(definitionFile) : undefined;
        if (scenario && !definition) {
          report('missing scenario definition in base');
          continue;
        }
        const steps = definition && joinScenario(definitionFile, original, await read(definition.oid));
        const hit = (shape: FrameShape | ResponseShape) => used.set(shape, (used.get(shape) ?? 0) + 1);
        const { counts: observed, sites } = project(original, steps, spec, hit, report);
        const first = sites[0];
        for (const key of Object.keys(observed) as (keyof Counts)[]) cell[key] += observed[key];
        if (head !== undefined && !changed) {
          if (first) report('field-bearing recording did not change', first);
          continue;
        }
        if (head === undefined && !first) continue;
        const { expected, removed } = subtract(baseText, sites);
        const text = head === undefined ? expected : await read(b.oid);
        const actual = readRecording(text, scenario);
        const moves: ReceiveMove[] = [];
        const delta = differences(file, original, actual, moves, scenario || !first ? undefined : suite.join('/').slice(0, -5));
        if (!first) {
          const location = delta[0];
          report('recording changed without carrying the selected field',
            location ? { case: location.case, path: location.path } : fileLocation);
        } else if (delta.length) {
          problems.push(...delta);
        } else if (text !== expected && !onlyReceiveEdits(expected, text, moves)) {
          report('recording bytes outside the field removals and reported receive moves changed', first);
        } else {
          receiveMoves.push(...moves);
          await emit?.(file, expected, removed);
        }
      } catch (error) {
        report(error instanceof Error ? error.message : String(error));
      }
    }
  });
  for (const shape of [...spec.frames, ...spec.responses]) {
    if (used.has(shape) === ('unrecorded' in shape && shape.unrecorded === true)) {
      problems.push({ file: '<shape>', ...fileLocation,
        reason: `expected ${used.has(shape) ? 'zero' : 'at least one'} committed occurrences: ${JSON.stringify(shape)}` });
    }
  }
  const routes = spec.responses.map(shape =>
    ({ method: shape.method, path: shape.path, status: shape.status, responses: used.get(shape) ?? 0 }));
  return { counts, routes, examined, receiveMoves, problems, elapsedMs: performance.now() - start };
}

function onlyReceiveEdits(expected: string, actual: string, moves: ReceiveMove[]): boolean {
  if (!moves.length) return false;
  const strip = (text: string) => {
    const tree = parseTree(text);
    if (!tree) return;
    const positions = moves.map(move => findNodeAtLocation(tree, [move.case, ...parseJsonPath(move.path)]));
    if (positions.some(node => node?.type !== 'array')) return;
    let stripped = '';
    let end = 0;
    for (const node of positions.sort((a, b) => a!.offset - b!.offset)) {
      stripped += text.slice(end, node!.offset);
      end = node!.offset + node!.length;
    }
    return stripped + text.slice(end);
  };
  const source = strip(expected);
  return source !== undefined && source === strip(actual);
}

export async function emitRecordings(repo: string, base: string, spec: RemovalSpec, output: string) {
  const existing = await lstat(output).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (existing) throw new Error(`Output already exists: ${output}`);
  const staged = await mkdtemp(join(dirname(output), '.recording-field-removal-'));
  try {
    const inventory: RemovalInventory = {};
    const result = await checkRecordingRemoval(repo, base, undefined, spec, async (file, text, removed) => {
      const dest = join(staged, file);
      await mkdir(dirname(dest), { recursive: true });
      await writeFile(dest, text);
      inventory[file] = removed;
    });
    if (!result.problems.length) {
      await writeFile(join(staged, 'removed-fields.json'), JSON.stringify(inventory, null, 2) + '\n');
      await rename(staged, output);
    }
    return result;
  } finally {
    await rm(staged, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const usage = 'Usage: bun parity/src/check-recording-field-removal.ts --shape FILE BASE (HEAD | --dry-run | --out DIRECTORY)';
  try {
    const { positionals: [base, head, ...extra], values } = parseArgs({
      allowPositionals: true,
      options: { shape: { type: 'string' }, 'dry-run': { type: 'boolean' }, out: { type: 'string' } },
    });
    if (!values.shape || !base || extra.length || [head, values['dry-run'], values.out].filter(Boolean).length !== 1) throw new Error(usage);
    const spec = parseRemovalSpec(JSON.parse(await readFile(values.shape, 'utf8')));
    const repo = resolve(import.meta.dir, '../..');
    const { problems, ...summary } = await (values.out ? emitRecordings(repo, base, spec, resolve(values.out))
      : checkRecordingRemoval(repo, base, head, spec));
    console.log(JSON.stringify(summary, null, 2));
    for (const { file, case: name, path, reason } of problems) console.error(`${file} :: ${name} at ${path}: ${reason}`);
    process.exitCode = Number(problems.length > 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
