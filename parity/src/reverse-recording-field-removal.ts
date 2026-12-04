import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { committedBlobs, recordingRoots, withGitBlobs } from './git-blobs.js';
import { isObject, type Json } from './wildcard.js';

function restore(head: string, edits: Json, file: string): string {
  if (!Array.isArray(edits) || !edits.length) throw new Error('empty removal inventory');
  const document: Json = JSON.parse(head);
  const seen = new Set<string>();
  const output: string[] = [];
  let previous = 0;
  for (const edit of edits) {
    if (!isObject(edit) || typeof edit.offset !== 'number' || !Number.isSafeInteger(edit.offset)
      || edit.offset < previous || edit.offset > head.length || typeof edit.text !== 'string' || !edit.text
      || !Array.isArray(edit.parts) || !edit.parts.length || typeof edit.parts.at(-1) !== 'string'
      || typeof edit.case !== 'string' || typeof edit.path !== 'string') throw new Error('invalid removal inventory entry');
    const location = `${edit.case} at ${edit.path}`;
    if (seen.has(JSON.stringify(edit.parts))) throw new Error(`${location}: duplicate removed property`);
    seen.add(JSON.stringify(edit.parts));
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
  }
  output.push(head.slice(previous));
  return output.join('');
}

/** Restores only inventoried property bytes into the installed blobs; never calls the projection or emitter. */
export async function reverseRecordingRemoval(repo: string, base: string, head: string, inventory: Json) {
  if (!isObject(inventory) || !Object.keys(inventory).length) throw new Error('expected a nonempty removal inventory');
  const { suites, goldens, scenarios, policies } = recordingRoots;
  const paths = [suites, goldens, scenarios, ...policies];
  const left = committedBlobs(repo, base, paths);
  const right = committedBlobs(repo, head, paths);
  const problems: string[] = [];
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
        const original = await read(a.oid);
        const inverted = restore(await read(b.oid), inventory[file]!, file);
        if (original !== inverted) fail('inserting the inventoried bytes does not recover the base blob at $');
        else restored++;
      } catch (error) {
        fail(error instanceof Error ? error.message : String(error));
      }
    }
  });
  return { restored, problems };
}

if (import.meta.main) {
  const [base, head, inventory, ...extra] = Bun.argv.slice(2);
  try {
    if (!base || !head || !inventory || extra.length) {
      throw new Error('Usage: bun parity/src/reverse-recording-field-removal.ts BASE HEAD removed-fields.json');
    }
    const result = await reverseRecordingRemoval(resolve(import.meta.dir, '../..'), base, head,
      JSON.parse(await readFile(inventory, 'utf8')));
    for (const problem of result.problems) console.error(problem);
    console.log(`Reverse check: ${result.restored} blobs restored byte for byte`);
    process.exitCode = Number(result.problems.length > 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
