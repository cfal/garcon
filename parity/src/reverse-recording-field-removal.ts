import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { findNodeAtLocation, parseTree } from 'jsonc-parser';
import { parseRemovalSpec, type RemovalSpec } from './check-recording-field-removal.js';
import { committedBlobs, recordingRoots, withGitBlobs } from './git-blobs.js';
import { assertScenario, type Scenario, type ScenarioStep } from './scenario.js';
import { deriveSettingsHeadLengths, headLengthKey } from './settings-head-lengths.js';
import { laneBackends } from './suite-lanes.js';
import { expandTraps } from './traps.js';
import { childPath, isObject, type Json } from './wildcard.js';

const index = (value: Json | undefined): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;

function scopedPath(file: string, base: Json, title: string, parts: Json[], spec: RemovalSpec,
  steps: readonly ScenarioStep[]): string | undefined {
  const { suites, goldens } = recordingRoots;
  const matches = (tail: Json[], field: string[]) => tail.length === field.length && tail.every((key, i) => key === field[i]);
  if (file.startsWith(suites)) {
    const [lane] = file.slice(suites.length).split('/');
    const [name, stream, group, socket, frameIndex, ...field] = parts;
    if (!lane || !Object.hasOwn(laneBackends, lane) || name !== title || stream !== 'broadcasts'
      || typeof group !== 'string' || typeof socket !== 'string' || !/^[1-9]\d*$/.test(socket) || !index(frameIndex)) return;
    const shape = spec.frames.find(entry => group === JSON.stringify([entry.chat, entry.type]) && matches(field, entry.field));
    const trace = isObject(base) ? base[title] : undefined;
    const sockets = isObject(trace) && isObject(trace.broadcasts) ? trace.broadcasts[group] : undefined;
    const frames = isObject(sockets) ? sockets[socket] : undefined;
    const frame = Array.isArray(frames) ? frames[frameIndex] : undefined;
    if (shape && isObject(frame) && frame.type === shape.type) return parts.slice(1).reduce<string>((path, part) =>
      childPath(path, part as string | number), '$');
    return;
  }
  if (!file.startsWith(goldens)) return;
  const [cases, caseIndex, expected, body, value, ...field] = parts;
  if (cases !== 'cases' || !index(caseIndex) || expected !== 'expected' || body !== 'body' || value !== 'value') return;
  const recorded = isObject(base) && Array.isArray(base.cases) ? base.cases[caseIndex] : undefined;
  const response = isObject(recorded) && recorded.name === title ? recorded.expected : undefined;
  if (!isObject(response) || !isObject(response.request) || !isObject(response.body) || response.body.kind !== 'json') return;
  const { method, path } = response.request;
  const [step, ...ambiguous] = steps.filter(step => step.name === title);
  if (ambiguous.length || !step?.http || step.http.method !== method || (step.http.originPath ?? step.http.path ?? '/') !== path) return;
  if (spec.responses.some(shape =>
    !shape.unrecorded && shape.method === method && shape.path === path && shape.status === response.status && matches(field, shape.field))) {
    return parts.reduce<string>((path, part) => childPath(path, part as string | number), '$');
  }
}

function restore(base: string, head: string, edits: Json, file: string, spec: RemovalSpec, definition: Scenario | undefined,
  restoredHeads: Set<string>): string {
  if (!Array.isArray(edits) || !edits.length) throw new Error('empty removal inventory');
  const original: Json = JSON.parse(base);
  const tree = parseTree(base);
  if (!tree) throw new Error('invalid base recording');
  const document: Json = JSON.parse(head);
  const steps = definition ? expandTraps(definition) : [];
  const expectedHeads = new Map(definition ? deriveSettingsHeadLengths(definition, original, spec.headLengths)
    .map(entry => [entry.case, entry]) : []);
  const headTree = expectedHeads.size ? parseTree(head) : undefined;
  const seen = new Set<string>();
  const output: string[] = [];
  let previous = 0;
  let inserted = 0;
  for (const edit of edits) {
    if (!isObject(edit) || typeof edit.offset !== 'number' || !Number.isSafeInteger(edit.offset)
      || edit.offset < previous || edit.offset > head.length || typeof edit.text !== 'string' || !edit.text
      || !Array.isArray(edit.parts) || !edit.parts.length || typeof edit.parts.at(-1) !== 'string'
      || typeof edit.case !== 'string' || typeof edit.path !== 'string') throw new Error('invalid removal inventory entry');
    const location = `${edit.case} at ${edit.path}`;
    if (Object.hasOwn(edit, 'replacement')) {
      const entry = expectedHeads.get(edit.case);
      if (!entry || edit.path !== entry.path || JSON.stringify(edit.parts) !== JSON.stringify(entry.parts)
        || edit.replacement !== JSON.stringify(entry.length)) {
        throw new Error(`${location}: replacement is not a declared settings HEAD length adjustment`);
      }
      const before = findNodeAtLocation(tree, entry.parts);
      const after = headTree && findNodeAtLocation(headTree, entry.parts);
      if (before?.value !== entry.oldLength || after?.value !== entry.length || before.offset !== edit.offset + inserted
        || after.offset !== edit.offset || base.slice(before.offset, before.offset + before.length) !== edit.text
        || head.slice(after.offset, after.offset + after.length) !== edit.replacement) {
        throw new Error(`${location}: inventory is not confined to the exact HEAD length strings`);
      }
      output.push(head.slice(previous, edit.offset), edit.text);
      previous = after.offset + after.length;
      inserted += before.length - after.length;
      expectedHeads.delete(edit.case);
      restoredHeads.add(headLengthKey(entry.scenario, entry.case));
      continue;
    }
    if (scopedPath(file, original, edit.case, edit.parts, spec, steps) !== edit.path) {
      throw new Error(`${location}: removal is outside the declared shapes`);
    }
    if (seen.has(JSON.stringify(edit.parts))) throw new Error(`${location}: duplicate removed property`);
    seen.add(JSON.stringify(edit.parts));
    const fragment = edit.text.trim();
    const member = fragment.startsWith(',') ? fragment.slice(1) : fragment.endsWith(',') ? fragment.slice(0, -1) : fragment;
    const errors: Parameters<typeof parseTree>[1] = [];
    const object = parseTree(`{${member}}`, errors, { disallowComments: true });
    if (errors.length || object?.children?.length !== 1 || object.children[0]?.children?.[0]?.value !== edit.parts.at(-1)) {
      throw new Error(`${location}: inventoried fragment is not exactly one selected JSON property`);
    }
    // The single property must also be the one at the claimed base location.
    const property = findNodeAtLocation(tree, edit.parts as (string | number)[])?.parent;
    const start = edit.offset + inserted;
    const end = start + edit.text.length;
    if (!property || property.type !== 'property' || property.offset < start || property.offset + property.length > end
      || !/^[\s,]*$/.test(base.slice(start, property.offset))
      || !/^[\s,]*$/.test(base.slice(property.offset + property.length, end))) {
      throw new Error(`${location}: inventory fragment is not confined to the selected property`);
    }
    let parent: Json | undefined = document;
    for (const key of edit.parts.slice(0, -1)) {
      if (typeof key === 'string' && isObject(parent) && Object.hasOwn(parent, key)) parent = parent[key];
      else if (typeof key === 'number' && Number.isSafeInteger(key) && key >= 0 && Array.isArray(parent)) parent = parent[key];
      else throw new Error(`${location}: missing parent in ${file}`);
    }
    if (!isObject(parent) || Object.hasOwn(parent, edit.parts.at(-1) as string)) {
      throw new Error(`${location}: removed property is still present or its parent is missing`);
    }
    output.push(head.slice(previous, edit.offset), edit.text);
    previous = edit.offset;
    inserted += edit.text.length;
  }
  output.push(head.slice(previous));
  return output.join('');
}

/** Restores only inventoried property and HEAD length bytes; never calls the projection or emitter. */
export async function reverseRecordingRemoval(repo: string, base: string, head: string, inventory: Json, spec: RemovalSpec) {
  if (!isObject(inventory) || !Object.keys(inventory).length) throw new Error('expected a nonempty removal inventory');
  const { suites, goldens, scenarios, policies } = recordingRoots;
  const paths = [suites, goldens, scenarios, ...policies];
  const left = committedBlobs(repo, base, paths);
  const right = committedBlobs(repo, head, paths);
  const problems: string[] = [];
  const restoredHeads = new Set<string>();
  let restored = 0;
  await withGitBlobs(repo, async read => {
    for (const file of new Set([...left.keys(), ...right.keys(), ...Object.keys(inventory)])) {
      const a = left.get(file);
      const b = right.get(file);
      const fail = (reason: string) => problems.push(`${file} :: ${reason}`);
      if (!a || !b || a.mode !== b.mode || a.mode !== '100644') { fail('missing, added or changed file mode at $'); continue; }
      if (!Object.hasOwn(inventory, file)) {
        if (a.oid !== b.oid) fail('uninventoried blob changed at $');
        continue;
      }
      if (!file.startsWith(suites) && !file.startsWith(goldens)) { fail('not a recording at $'); continue; }
      try {
        let definition: Scenario | undefined;
        if (file.startsWith(goldens)) {
          const definitionFile = scenarios + file.slice(goldens.length);
          const blob = left.get(definitionFile);
          if (!blob) throw new Error('scenario definition is missing');
          const parsed: unknown = JSON.parse(await read(blob.oid));
          assertScenario(parsed, definitionFile);
          definition = parsed;
          if (definitionFile !== scenarios + definition.name + '.json') throw new Error('scenario name does not match the file');
        }
        const original = await read(a.oid);
        const inverted = restore(original, await read(b.oid), inventory[file]!, file, spec, definition, restoredHeads);
        if (original !== inverted) fail('inserting the inventoried bytes does not recover the base blob at $');
        else restored++;
      } catch (error) {
        fail(error instanceof Error ? error.message : String(error));
      }
    }
  });
  for (const pin of spec.headLengths?.cases ?? []) {
    if (!restoredHeads.has(headLengthKey(pin.scenario, pin.case))) {
      problems.push(`${goldens}${pin.scenario}.json :: ${pin.case} at $.expected.headers: pinned HEAD length was not restored`);
    }
  }
  return { restored, problems };
}

if (import.meta.main) {
  try {
    const { positionals: [base, head, inventory, ...extra], values } = parseArgs({
      allowPositionals: true, options: { shape: { type: 'string' } },
    });
    if (!base || !head || !inventory || extra.length || !values.shape) {
      throw new Error('Usage: bun parity/src/reverse-recording-field-removal.ts --shape FILE BASE HEAD removed-fields.json');
    }
    const spec = parseRemovalSpec(JSON.parse(await readFile(values.shape, 'utf8')));
    const result = await reverseRecordingRemoval(resolve(import.meta.dir, '../..'), base, head,
      JSON.parse(await readFile(inventory, 'utf8')), spec);
    for (const problem of result.problems) console.error(problem);
    console.log(`Reverse check: ${result.restored} blobs restored byte for byte`);
    process.exitCode = Number(result.problems.length > 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
