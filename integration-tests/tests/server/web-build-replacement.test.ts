import { expect, test } from 'bun:test';
import { copyFile, mkdir, rename, stat, utimes, writeFile } from 'node:fs/promises';
import { get, type IncomingMessage } from 'node:http';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { RUNTIME_BASE_PATH_TOKEN } from '../../../contract/runtime-shell.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

const chunk = '_app/immutable/chunk.js';
const large = '_app/immutable/large.js';
const largeBytes = 16 * 1024 * 1024;
const timestamp = new Date('2026-01-01T00:00:00Z');

async function stage(root: string, version: string): Promise<string> {
  const path = join(root, version + '.tar');
  const source = join(root, version);
  await mkdir(join(source, '_app/immutable'), { recursive: true });
  const files = {
    'index.html': `<html><head><title>Garcon</title></head><body>${RUNTIME_BASE_PATH_TOKEN}/${version}</body></html>`,
    'site.webmanifest': '{"name":"Garcon","start_url":"./","scope":"./"}',
    'service-worker.js': `self.version = "${version}"`,
    [chunk]: version.repeat(8192),
    [large]: Buffer.alloc(largeBytes, version),
  };
  for (const [name, contents] of Object.entries(files)) await writeFile(join(source, name), contents);
  const tar = Bun.spawn(['tar', '-cf', path, ...Object.keys(files)], { cwd: source, stderr: 'pipe' });
  const error = await new Response(tar.stderr).text();
  if (await tar.exited !== 0) throw new Error(error);
  await utimes(path, timestamp, timestamp);
  return path;
}

function pausedResponse(url: string): Promise<IncomingMessage> {
  return new Promise((resolve, reject) => {
    get(url, { headers: { 'Accept-Encoding': 'identity' } }, response => {
      response.pause();
      resolve(response);
    }).once('error', reject);
  });
}

test('web archive replacement preserves active responses and the last valid build', async () => {
  await withIntegrationFixture('web-build-replacement', async ({ garcon, dirs }) => {
    const live = join(dirs.root, 'garcon-web.tar');
    const next = await stage(dirs.root, 'B');
    const restore = join(dirs.root, 'restore.tar');
    await copyFile(live, restore);
    const original = await stat(live);
    expect(await stat(next)).toMatchObject({ size: original.size, mtimeMs: original.mtimeMs });

    const checkChunk = async (version: string) => {
      const response = await fetch(`${garcon.baseUrl}/${chunk}`, {
        headers: { 'Accept-Encoding': 'gzip' }, decompress: false,
      });
      expect(response.status).toBe(200);
      expect(response.headers.get('content-encoding')).toBe('gzip');
      expect(gunzipSync(await response.arrayBuffer()).toString()).toBe(version.repeat(8192));
    };
    await checkChunk('A');
    await checkChunk('A');
    const active = await pausedResponse(`${garcon.baseUrl}/${large}`);
    try {
      expect(active.statusCode).toBe(200);
      await rename(next, live);
      const [, , status] = await Promise.all([
        checkChunk('B'),
        checkChunk('B'),
        fetch(garcon.baseUrl + '/api/v1/auth/status', { signal: AbortSignal.timeout(5000) }),
      ]);
      expect(status.status).toBe(200);
      await status.text();
      let received = 0;
      for await (const bytes of active) {
        expect(Buffer.from(bytes).equals(Buffer.alloc(bytes.length, 'A'))).toBe(true);
        received += bytes.length;
      }
      expect(received).toBe(largeBytes);
    } finally {
      active.destroy();
    }
    const broken = join(dirs.root, 'broken.tar');
    await writeFile(broken, 'invalid');
    await rename(broken, live);
    await checkChunk('B');
    expect(await (await fetch(garcon.baseUrl + '/')).text()).toContain('/B</body>');
    await rename(restore, live);
    await checkChunk('A');
  }, {
    executionBackend: 'local',
    resolveServerEnvironment: ({ root }) => ({ GARCON_WEB_BUILD_FILE: join(root, 'garcon-web.tar') }),
    prepareControllerWorkspace: async ({ root }) => {
      await rename(await stage(root, 'A'), join(root, 'garcon-web.tar'));
    },
  });
}, 30_000);
