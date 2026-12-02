import { strict as assert } from 'node:assert';
import { createHash } from 'node:crypto';
import { rename, writeFile } from 'node:fs/promises';
import { request, type IncomingMessage } from 'node:http';
import { join } from 'node:path';
import { compressHttpResponse } from '../../../../legacy/server/controller/lib/http-compression.ts';

assert.equal(Bun.version, '1.4.3');
const root = Bun.argv[2]!;
const nativePort = Bun.argv[3] ? Number(Bun.argv[3]) : undefined;
const path = join(root, 'data.txt');
const shortPath = join(root, 'short.txt');
const emptyPath = join(root, 'empty.txt');
const replacement = join(root, 'replacement.txt');
const data = Buffer.from('0123456789'.repeat(512));
const changedSize = 16 * 1024 * 1024;
const maxChunks = 1024;
const chunk = new Uint8Array(32 * 1024);
let pulls = 0;
const cancelled = Promise.withResolvers<void>();

await writeFile(path, data);
await writeFile(shortPath, data.subarray(0, 38));
await writeFile(emptyPath, '');
const server = nativePort ? undefined : Bun.serve({
  hostname: '0.0.0.0',
  port: 0,
  async fetch(req) {
    const name = new URL(req.url).pathname;
    if (name === '/health') return new Response('ok');
    const headers = new Headers({ 'Content-Type': 'text/plain; charset=utf-8', ETag: '"current"' });
    if (name === '/cancel') {
      headers.set('Content-Length', String(chunk.byteLength * maxChunks));
      const stream = new ReadableStream<Uint8Array<ArrayBuffer>>({
        pull(controller) {
          pulls++;
          controller.enqueue(chunk);
          if (pulls === maxChunks) controller.close();
        },
        cancel() { cancelled.resolve(); },
      }, { highWaterMark: 0 });
      return compressHttpResponse(req, new Response(stream, { headers }));
    }
    const file = Bun.file(name.startsWith('/short') ? shortPath : name.startsWith('/empty') ? emptyPath : path);
    assert(await file.exists());
    if (!name.endsWith('implicit')) headers.set('Content-Length', String(file.size));
    return compressHttpResponse(req, new Response(file, { headers }));
  },
});

function get(name: string, range?: string, ifRange?: string, method = 'GET'): Promise<IncomingMessage> {
  const headers: Record<string, string> = { 'Accept-Encoding': 'identity' };
  if (range) headers.Range = range;
  if (ifRange) headers['If-Range'] = ifRange;
  return new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port: nativePort ?? server!.port, path: '/' + name, method, headers }, resolve);
    req.on('error', reject);
    req.setTimeout(3000, () => req.destroy(new Error('Timed out reading original file response')));
    req.end();
  });
}

async function fingerprint(body: IncomingMessage, first?: Uint8Array) {
  const hash = createHash('sha256');
  let length = 0;
  const add = (chunk: Uint8Array) => { length += chunk.length; hash.update(chunk); };
  if (first) add(first);
  for await (const chunk of body) add(chunk as Buffer);
  return { length, sha256: hash.digest('hex') };
}

function firstChunk(body: IncomingMessage): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    body.once('error', reject);
    body.once('data', (chunk: Buffer) => { body.pause(); resolve(chunk); });
  });
}

try {
  const cases: readonly [string, string?, string?, 'HEAD'?][] = [
    ['explicit', undefined, undefined],
    ['explicit', 'bytes=4-6', undefined],
    ['explicit', 'bytes=240-495', undefined],
    ['explicit', 'bytes=-11', undefined],
    ['explicit', 'bytes=8192-', undefined],
    ['explicit', 'bytes=3-1', undefined],
    ['explicit', 'bytes=4-6', '"stale"'],
    ['explicit', 'bytes=4-6', '"current"'],
    ['implicit', undefined, undefined],
    ['implicit', 'bytes=4-6', undefined],
    ['short-implicit', 'bytes=4-6', undefined],
    ['short-explicit', 'bytes=3-1', undefined],
    ['empty-implicit', 'bytes=4-6', undefined],
    ['short-implicit', 'bytes=4-6', undefined, 'HEAD'],
    ['implicit', 'bytes=4-6', undefined, 'HEAD'],
  ];
  const responses = [];
  for (const [name, range, ifRange, method] of cases) {
    const body = await get(name, range, ifRange, method);
    const headers = Object.fromEntries(['accept-ranges', 'content-length', 'content-range', 'transfer-encoding', 'vary']
      .flatMap(key => body.headers[key] === undefined ? [] : [[key, body.headers[key]]]));
    responses.push({ status: body.statusCode, headers, ...await fingerprint(body) });
  }

  let consumer: { stoppedBeforeEof: boolean; cancelled: boolean } | undefined;
  if (!nativePort) {
    const stalled = await get('cancel', 'bytes=0-');
    await firstChunk(stalled);
    assert.equal((await fingerprint(await get('health'))).length, 2);
    const stoppedBeforeEof = pulls < maxChunks;
    stalled.destroy();
    const abortTimer = setTimeout(() => cancelled.reject(new Error('Original never cancelled the file source')), 3000);
    try { await cancelled.promise; } finally { clearTimeout(abortTimer); }
    consumer = { stoppedBeforeEof, cancelled: true };
  }

  await writeFile(path, Buffer.alloc(changedSize, 0x61));
  await writeFile(replacement, 'replacement');
  const active = await get('explicit', 'bytes=0-');
  const first = await firstChunk(active);
  assert(first.length < changedSize);
  await rename(replacement, path);
  const streamDuringReplacement = await fingerprint(active, first);
  const newRepresentation = await fingerprint(await get('explicit'));
  console.log(JSON.stringify({ responses, consumer, streamDuringReplacement, newRepresentation }, null, 2));
} finally {
  await server?.stop(true);
}
