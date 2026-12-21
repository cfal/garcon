import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { access, readFile, readdir } from 'node:fs/promises';
import { constants } from 'node:fs';
import { join } from 'node:path';
import { sha256File } from './rust-packaging.js';

export const armExecutor = 'garcon-executor-linux-aarch64-musl';

export function assertStaticArm64(headers: string) {
  assert.match(headers, /^\s*Class:\s+ELF64\s*$/m);
  assert.match(headers, /^\s*Machine:\s+AArch64\s*$/m);
  assert.match(headers, /^\s*LOAD\s/m);
  assert.doesNotMatch(headers, /^\s*INTERP\s|\(NEEDED\)/m);
}

export async function verifyArmPackage(directory: string) {
  const entries = await readdir(directory, { withFileTypes: true });
  assert.ok(entries.every(entry => entry.isFile()));
  const expected = ['LICENSE', armExecutor, armExecutor + '.sha256'];
  assert.deepEqual(entries.map(entry => entry.name).sort(), expected.sort());
  assert.deepEqual(await readFile(join(directory, 'LICENSE')), await readFile(join(import.meta.dir, '../LICENSE')));
  const file = join(directory, armExecutor);
  await access(file, constants.X_OK);
  const digest = await sha256File(file);
  assert.equal(await readFile(file + '.sha256', 'utf8'), digest + '  ' + armExecutor + '\n');
  const headers = execFileSync('readelf', ['-hlWd', file], {
    encoding: 'utf8', env: { ...process.env, LC_ALL: 'C' },
  });
  assertStaticArm64(headers);
  console.log(armExecutor, Bun.file(file).size, digest);
}

if (import.meta.main) {
  assert.equal(process.platform, 'linux');
  assert.equal(process.arch, 'arm64');
  assert.equal(Bun.argv.length, 3);
  await verifyArmPackage(Bun.argv[2]);
}
