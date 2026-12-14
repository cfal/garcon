import assert from 'node:assert/strict';
import { readdir } from 'node:fs/promises';
import { join } from 'node:path';

export async function smokeWebArchive(install: string, request: (path: string) => Promise<Response>) {
  assert.ok(!(await readdir(install)).includes('web'), 'Unexpected web directory');
  const page = await request('/');
  assert.equal(page.status, 200);
  assert.match(page.headers.get('content-type') ?? '', /text\/html/);
  const asset = /_app\/immutable\/[A-Za-z0-9./_-]+\.js/.exec(await page.text())?.[0];
  assert.ok(asset, 'No immutable JavaScript asset in the served shell');
  const archived = Bun.spawnSync(['tar', '-xOf', join(install, 'bin/garcon-web.tar'), asset], { stdout: 'pipe', stderr: 'pipe' });
  assert.equal(archived.exitCode, 0, archived.stderr.toString());
  assert.ok(archived.stdout.length > 0, asset);
  const served = await request(`/${asset}`);
  assert.equal(served.status, 200, asset);
  assert.deepEqual(Buffer.from(await served.arrayBuffer()), archived.stdout);
  return asset;
}
