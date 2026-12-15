import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';

export function readCaseBytes(directory: string): Buffer {
  const plain = join(directory, 'cases.jsonl');
  const compressed = join(directory, 'cases.jsonl.gz');
  if (!existsSync(compressed)) return readFileSync(plain);
  if (existsSync(plain)) throw new Error(`${directory}: both cases.jsonl and cases.jsonl.gz exist`);
  return gunzipSync(readFileSync(compressed));
}
