import { readFile, readdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { parseJunit, type JunitFailure } from '../compare-junit.js';
import { parseRemovalSpec, type RemovalSpec } from './check-recording-field-removal.js';
import { committedBlobs, recordingRoots, withGitBlobs } from './git-blobs.js';
import { hasEffectiveSettings, headLengthKey, settingsHeadResponse } from './settings-head-lengths.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { traceCaptureOutcomes, type OriginalOnlyTest } from './suite-outcomes.js';
import { scopedOriginalOnlyTraceTitles } from './suite-trace-check.js';
import { traceOccurrences, traceRepeatEvidence, type RepeatEvidence } from './trace-occurrences.js';
import { decodeTraceTests } from './trace-storage.js';
import { isUnstableOriginal, parseTraceExclusions } from './trace-unstable.js';
import { RAW_CAPTURE_PROOF, readRawCaptureEvidence, readTraces, unfurledTracePayloads } from './traces.js';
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
type Sockets = Map<string, Json[]>;
type PayloadView = (title: string, golden: Json, occurrenceOrdered: Record<string, Json> | undefined) =>
  [Json | undefined, Json | undefined];
const framesAt = (trace: Json | undefined, group: string, socket: string) => {
  const sockets = isObject(trace) && isObject(trace.broadcasts) ? trace.broadcasts[group] : undefined;
  const frames = isObject(sockets) ? sockets[socket] : undefined;
  return Array.isArray(frames) ? frames : [];
};

// This never runs republication folding, legacy receive projection or suite allowances.
export function auditCapturedFrames(goldens: Record<string, Json>, records: Json[], spec: RemovalSpec, payloadView?: PayloadView,
  repeatEvidence: RepeatEvidence = new Map()) {
  const { captures, problems } = traceOccurrences(records, repeatEvidence);
  const observed = new Map<string, Map<string, Sockets>>();
  let frames = 0;
  let rawFrames = 0;
  let unrecordedFrames = 0;
  let responses = 0;
  for (const [title, occurrences] of captures) {
    const groups = new Map<string, Sockets>();
    observed.set(title, groups);
    // Frames are ordered within each occurrence; socket numbers restart at each fixture.
    for (const { rows } of occurrences) {
      for (const row of rows) {
        if (row.stream === 'http') {
          const result = auditHttpPayload(row.value, spec);
          responses += Number(result.selected);
          if (result.problem) problems.push(`${title} at $.http[${row.order}]${result.problem.slice(1)}: unexpected HTTP response field`);
        }
        if (row.stream !== 'broadcasts') continue;
        const shape = spec.frames.find(entry => row.group === groupFor(entry));
        if (!shape) {
          const wire = row.value;
          if (isObject(wire) && spec.frames.some(entry => entry.type === wire.type && entry.chat === (wire.chatId ?? null))) {
            problems.push(`${title} at $.broadcasts: selected wire frame is recorded in the wrong group`);
          }
          continue;
        }
        if (typeof row.socket !== 'number' || !Number.isSafeInteger(row.socket) || row.socket <= 0
          || !isObject(row.value) || row.value.type !== shape.type) {
          problems.push(`${title} at $.broadcasts: invalid selected broadcast trace row`);
          continue;
        }
        const socket = String(row.socket);
        const group = groupFor(shape);
        const sockets = groups.get(group) ?? new Map<string, Json[]>();
        const items = sockets.get(socket) ?? [];
        const path = childPath(childPath('$.broadcasts', group), socket);
        if (own(row.value, shape.field)) {
          problems.push(`${title} at ${shape.field.reduce<string>(childPath, childPath(path, items.length))}: selected field is still present on the wire`);
        }
        items.push(row.value);
        rawFrames++;
        unrecordedFrames += Number(!Object.hasOwn(goldens, title));
        sockets.set(socket, items);
        groups.set(group, sockets);
      }
    }
  }
  for (const [title, golden] of Object.entries(goldens)) {
    const groups = observed.get(title);
    if (!groups) { problems.push(`${title} at $: no raw title`); continue; }
    const occurrenceOrdered = captures.get(title)!.length > 1
      ? Object.fromEntries([...groups].map(([group, sockets]) => [group, Object.fromEntries(sockets)]))
      : undefined;
    const projected = payloadView?.(title, golden, occurrenceOrdered);
    for (const shape of spec.frames) {
      const group = groupFor(shape);
      const path = childPath('$.broadcasts', group);
      const value = isObject(golden) && isObject(golden.broadcasts) ? golden.broadcasts[group] : undefined;
      const expected = value === undefined ? {} : value;
      const actual = groups.get(group) ?? new Map<string, Json[]>();
      if (!isObject(expected)) { problems.push(`${title} at ${path}: expected socket-indexed broadcasts`); continue; }
      for (const socket of new Set([...Object.keys(expected), ...actual.keys()])) {
        const at = childPath(path, socket);
        const got = actual.get(socket);
        const wanted = Object.hasOwn(expected, socket) ? expected[socket] : undefined;
        if (!got || !Array.isArray(wanted)) { problems.push(`${title} at ${at}: settings recipient differs`); continue; }
        frames += got.length;
        if (wanted.length !== got.length) {
          problems.push(`${title} at ${at}.length: expected ${wanted.length}, got ${got.length}`);
          continue;
        }
        const before = projected ? framesAt(projected[0], group, socket) : wanted;
        const after = projected ? framesAt(projected[1], group, socket) : got;
        if (before.length !== wanted.length || after.length !== got.length) {
          problems.push(`${title} at ${at}.length: payload projection changed the unfurled frame count`);
          continue;
        }
        for (const [i, value] of got.entries()) {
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
          const difference = firstDifference(before[i], after[i], field);
          if (difference) problems.push(`${title} at ${difference.path}: projected payload differs`);
        }
      }
    }
  }
  const unrecordedTitles = [...observed.keys()].filter(title => !Object.hasOwn(goldens, title)).sort();
  return { frames, rawFrames, unrecordedFrames, responses, unrecordedTitles, problems };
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

async function verifiedCapture(directory: string, lane: Lane, stack: 'original' | 'rust', originalOnly: OriginalOnlyTest[]) {
  const proof: Json = JSON.parse(await readFile(join(directory, RAW_CAPTURE_PROOF), 'utf8'));
  const reports = (await readdir(directory, { withFileTypes: true })).filter(file => file.isFile() && file.name.endsWith('.xml'));
  if (!isObject(proof) || Object.hasOwn(proof, 'rejection') || reports.length !== 1) throw new Error('missing or rejected capture proof');
  const trace = join(directory, 'trace');
  const { xml, launchLog, traceFiles, digests } = await readRawCaptureEvidence(trace, join(directory, reports[0]!.name));
  const failures: JunitFailure[] = [];
  const outcomes = parseJunit(xml, failures);
  const { rejection, allOriginalOnly } = traceCaptureOutcomes({ outcomes, failures }, stack === 'rust' ? originalOnly : []);
  if (!/<\/testsuites>\s*$/.test(xml) || rejection || (!allOriginalOnly && ![...outcomes.values()].some(values => values.includes('pass')))) {
    throw new Error('incomplete or failing JUnit report');
  }
  if (traceFiles > 1 || (!allOriginalOnly && traceFiles !== 1)
    || Object.entries(digests).some(([key, hash]) => proof[key] !== hash)) {
    throw new Error('trace/JUnit/launch inventory or digest mismatch');
  }
  const launches = new Set(launchLog.trimEnd().split('\n').filter(Boolean));
  const allows = (label: string) => /^(controller|worker|cli):(original|rust)$/.test(label)
    && (label.endsWith(`:${stack}`) || allOriginalOnly);
  if ([...launches].some(label => !allows(label))
    || (!allOriginalOnly && (!launches.has(`controller:${stack}`) || (lane !== 'local' && !launches.has(`worker:${stack}`))))) {
    throw new Error('launch evidence does not match the lane and stack');
  }
  return { trace, traceFiles, allOriginalOnly, outcomes };
}

function traceRunInventory(report: string, lane: Lane, stack: 'original' | 'rust') {
  const header = /^Stacks \(controller, worker, CLI\): left=(original,original,original|rust,rust,rust); right=(original,original,original|rust,rust,rust)\. Bun /m.exec(report);
  if (!header || header[1] === header[2]) throw new Error('expected a full original/native suite report');
  const side = header[1]!.startsWith(stack + ',') ? 'left' : 'right';
  const sample = `${stack}-compare-${side}`;
  const suites = new Set<string>();
  for (const match of report.matchAll(/^TRACE CAPTURE KEPT (\S+) (.+) \((left|right)\): (.+)$/gm)) {
    const [, capturedLane, suite, capturedSide, directory] = match;
    if (capturedLane !== lane || capturedSide !== side) continue;
    if (!suite?.startsWith('integration-tests/') || suite.split('/').some(part => !part || part === '..' || part === '.')
      || suite.includes('\\') || !directory?.endsWith(`/${lane}/${suite}/${sample}`) || suites.has(suite)) {
      throw new Error(`invalid or duplicate traced-run manifest entry: ${match[0]}`);
    }
    suites.add(suite);
  }
  if (!suites.size) throw new Error(`${lane}: no ${stack} trace captures in the suite report`);
  return { sample, suites };
}

export async function auditLane(repo: string, head: string, raw: string, report: string, lane: Lane, stack: 'original' | 'rust', spec: RemovalSpec) {
  const prefix = `${recordingRoots.suites}${lane}/`;
  const goldens = new Map([...committedBlobs(repo, head, [prefix])].map(([file, blob]) => [file.slice(prefix.length, -5), blob]));
  const manifest = traceRunInventory(report, lane, stack);
  const rawLane = join(raw, lane);
  const retained = new Set<string>();
  for (const pattern of [`**/${manifest.sample}/capture.json`, `**/${manifest.sample}/trace/**/*.jsonl`]) {
    const scan = new Bun.Glob(pattern);
    for await (const file of scan.scan(rawLane)) {
      retained.add(file.slice(0, file.lastIndexOf(`/${manifest.sample}/`)));
    }
  }
  const problems: string[] = [];
  const withoutGolden: { suite: string; suiteHasGolden: boolean; titles: string[]; frames: number }[] = [];
  const skippedOriginalOnly: { suite: string; titles: string[]; nativeNotExercised: boolean }[] = [];
  let frames = 0;
  let rawFrames = 0;
  let responses = 0;
  let suites = 0;
  await withGitBlobs(repo, async read => {
    const policies = committedBlobs(repo, head, ['parity/suite-original-only.json', 'parity/trace-unstable.json']);
    const policy = async (name: string): Promise<Json> => {
      const blob = policies.get(`parity/${name}.json`);
      if (!blob) throw new Error(`missing committed ${name}.json`);
      return JSON.parse(await read(blob.oid));
    };
    const originalOnly = await policy('suite-original-only') as unknown as OriginalOnlyTest[];
    const exclusions = parseTraceExclusions(await policy('trace-unstable'), lane);
    const unstableOriginalSuites = exclusions.filter(isUnstableOriginal).map(entry => entry.suite);
    for (const suite of new Set([...goldens.keys(), ...unstableOriginalSuites, ...manifest.suites, ...retained])) {
      if (!manifest.suites.has(suite)) problems.push(`${lane} :: ${suite}: not listed in the traced-run manifest`);
      if (!retained.has(suite)) {
        problems.push(`${lane} :: ${suite}: retained trace capture is missing`);
        continue;
      }
      const blob = goldens.get(suite);
      try {
        const directory = join(rawLane, suite, manifest.sample);
        const declarations = originalOnly.filter(entry => `integration-tests/${entry.file}` === suite);
        const { trace, traceFiles, allOriginalOnly, outcomes } = await verifiedCapture(directory, lane, stack, declarations);
        const rawRecords = traceFiles ? lines(await readFile(join(trace, suite + '.jsonl'), 'utf8')) : [];
        const actual = (await readTraces(trace, 'jsonl', true, undefined, stack)).get(suite) ?? {};
        const expected = blob ? decodeTraceTests(await read(blob.oid)) : {};
        const skipped = scopedOriginalOnlyTraceTitles(expected, [...Object.keys(expected), ...Object.keys(actual)], stack, declarations);
        const compared = Object.fromEntries(Object.entries(expected).filter(([title]) => !skipped.has(title)));
        if (skipped.size || allOriginalOnly) {
          skippedOriginalOnly.push({ suite, titles: [...skipped.keys()], nativeNotExercised: allOriginalOnly });
        }
        const result = auditCapturedFrames(compared, rawRecords, spec, (title, golden, occurrenceOrdered) => {
          const trace = actual[title];
          const ordered = occurrenceOrdered && isObject(trace) && isObject(trace.broadcasts)
            ? { ...trace, broadcasts: { ...trace.broadcasts, ...occurrenceOrdered } }
            : trace;
          return unfurledTracePayloads(suite, title, golden, ordered, exclusions);
        }, traceRepeatEvidence(suite, outcomes, declarations));
        problems.push(...result.problems.map(problem => `${lane} :: ${suite} :: ${problem}`));
        if (!blob || result.unrecordedTitles.length) {
          withoutGolden.push({ suite, suiteHasGolden: Boolean(blob), titles: result.unrecordedTitles, frames: result.unrecordedFrames });
        }
        frames += result.frames;
        rawFrames += result.rawFrames;
        responses += result.responses;
        suites++;
      } catch (error) {
        problems.push(`${lane} :: ${suite} :: <capture> at $: ${error instanceof Error ? error.message : String(error)}`);
      }
    }
  });
  if (!suites || !rawFrames) problems.push(`${lane}: no verified selected settings frames`);
  return { suites, frames, rawFrames, responses, withoutGolden, skippedOriginalOnly, problems };
}

function auditHeadLength(expected: Json | undefined, actual: Json, evidence: Json | undefined): string | undefined {
  const head = settingsHeadResponse(expected);
  const response = settingsHeadResponse(actual);
  if (!head || !response) return '$.expected: not an identity HEAD 200 with an empty body and decimal length';
  const request = firstDifference(head.request, response.request, '$.expected.request');
  if (request) return `${request.path}: replay HEAD request differs`;
  const compareHeaders = (headers: Json | undefined, path: string) => {
    if (!isObject(headers)) return path;
    for (const key of new Set([...Object.keys(head.headers), ...Object.keys(headers)])) {
      if (!Object.hasOwn(headers, key) || !Object.hasOwn(head.headers, key) || head.headers[key] !== headers[key]) return childPath(path, key);
    }
  };
  const recorded = compareHeaders(response.headers, '$.expected.headers');
  if (recorded) return `${recorded}: replay HEAD header differs`;
  if (!isObject(evidence)) return '$.headLengthEvidence: missing wire capture';
  for (const kind of ['head', 'identityHead'] as const) {
    const wire = evidence[kind];
    const path = `$.headLengthEvidence.${kind}`;
    if (!isObject(wire) || wire.status !== 200 || wire.bodyBytes !== 0) return `${path}: expected HEAD 200 and zero wire body bytes`;
    const header = compareHeaders(wire.headers, `${path}.headers`);
    if (header) return `${header}: wire HEAD header differs`;
  }
  const get = evidence.identityGet;
  const path = '$.headLengthEvidence.identityGet';
  if (!isObject(get) || get.status !== 200 || !isObject(get.headers) || Object.hasOwn(get.headers, 'content-encoding')
    || typeof get.bodyBase64 !== 'string') return `${path}: expected identity GET 200 with wire representation bytes`;
  const bytes = Buffer.from(get.bodyBase64, 'base64');
  if (bytes.toString('base64') !== get.bodyBase64 || String(bytes.length) !== head.length
    || (Object.hasOwn(get.headers, 'content-length') && get.headers['content-length'] !== head.length)) {
    return `${path}.bodyBase64: GET wire length ${bytes.length} differs from predicted HEAD length ${head.length}`;
  }
  try {
    const body: Json = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    if (!isObject(body) || hasEffectiveSettings(body)) return `${path}.body.uiEffective: GET wire body is not a settings object without uiEffective`;
  } catch {
    return `${path}.bodyBase64: GET wire bytes are not UTF-8 JSON`;
  }
}

export async function auditScenarioHttp(repo: string, head: string, path: string, spec: RemovalSpec) {
  const captures = new Map<string, { value: Json; evidence: Json | undefined }>();
  const problems: string[] = [];
  for (const row of lines(await readFile(path, 'utf8'))) {
    if (!isObject(row) || typeof row.scenario !== 'string' || typeof row.case !== 'string') throw new Error('invalid HTTP capture row');
    const key = headLengthKey(row.scenario, row.case);
    if (!Object.hasOwn(row, 'value') || captures.has(key)) throw new Error(`missing or duplicate HTTP capture at ${key}`);
    captures.set(key, { value: row.value!, evidence: row.headLengthEvidence });
  }
  const pins = new Map(spec.headLengths?.cases.map(pin => [headLengthKey(pin.scenario, pin.case), pin]));
  let headLengths = 0;
  let responses = 0;
  const goldens = committedBlobs(repo, head, [recordingRoots.goldens]);
  await withGitBlobs(repo, async read => {
    for (const [file, blob] of goldens) {
      const document: Json = JSON.parse(await read(blob.oid));
      if (!isObject(document) || !Array.isArray(document.cases)) throw new Error(`invalid golden: ${file}`);
      for (const row of document.cases) {
        if (!isObject(row)) throw new Error(`invalid case: ${file}`);
        const wanted = auditHttpPayload(row.expected, spec);
        const key = headLengthKey(document.scenario, row.name);
        const captured = captures.get(key);
        captures.delete(key);
        if (pins.delete(key)) {
          const problem = captured ? auditHeadLength(row.expected, captured.value, captured.evidence) : '$.expected: missing HEAD capture';
          if (problem) problems.push(`${file} :: ${row.name} at ${problem}`);
          else headLengths++;
        } else if (captured?.evidence !== undefined) {
          problems.push(`${file} :: ${row.name} at $.headLengthEvidence: evidence outside pinned HEAD cases`);
        }
        const got = captured?.value;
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
  for (const pin of pins.values()) {
    problems.push(`${recordingRoots.goldens}${pin.scenario}.json :: ${pin.case} at $.expected: pinned HEAD case has no committed recording`);
  }
  for (const [key, { value, evidence }] of captures) {
    if (evidence !== undefined || auditHttpPayload(value, spec).selected) problems.push(`${key} at $: selected HTTP capture has no committed case`);
  }
  if (!responses) problems.push('No selected HTTP scenario responses checked');
  return { responses, headLengths, problems };
}

if (import.meta.main) {
  const usage = 'Usage: bun parity/src/audit-recording-field-removal.ts --shape FILE HEAD (--raw ROOT --report FILE --lane LANE --stack original|rust | --http FILE)';
  try {
    const { positionals: [head, ...extra], values } = parseArgs({
      allowPositionals: true,
      options: { shape: { type: 'string' }, raw: { type: 'string' }, lane: { type: 'string' },
        stack: { type: 'string' }, http: { type: 'string' }, report: { type: 'string' } },
    });
    if (!head || extra.length || !values.shape || Boolean(values.raw) === Boolean(values.http)) throw new Error(usage);
    const spec = parseRemovalSpec(JSON.parse(await readFile(values.shape, 'utf8')));
    const repo = resolve(import.meta.dir, '../..');
    const stack = values.stack;
    if (values.raw && (!values.report || !values.lane || (stack !== 'original' && stack !== 'rust'))) throw new Error(usage);
    const { problems, ...summary } = values.http ? await auditScenarioHttp(repo, head, values.http, spec)
      : await auditLane(repo, head, values.raw!, await readFile(values.report!, 'utf8'), parseLane(values.lane!), stack as 'original' | 'rust', spec);
    console.log(JSON.stringify(summary, null, 2));
    for (const problem of problems) console.error(problem);
    process.exitCode = Number(problems.length > 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
