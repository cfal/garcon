import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { mock } from 'bun:test';

const root = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'carryover-source-open-'));
const file = path.join(root, 'page.json.br');
const requested = Promise.withResolvers<void>();
const release = Promise.withResolvers<void>();
const opened = Promise.withResolvers<string | undefined>();
const decompressorClosed = Promise.withResolvers<void>();
const createSource = fs.createReadStream;
const createDecompressor = zlib.createBrotliDecompress;

mock.module('node:fs', () => ({
  ...fs,
  createReadStream(source: string) {
    assert.equal(source, file);
    return createSource(source, {
      fs: {
        open(name, flags, mode, callback) {
          requested.resolve();
          void release.promise.then(() => fs.open(name, flags, mode, (error, fd) => {
            opened.resolve(error?.code);
            callback(error, fd);
          }));
        },
        close: fs.close,
        read: fs.read,
      },
    });
  },
}));
mock.module('node:zlib', () => ({
  ...zlib,
  createBrotliDecompress() {
    return createDecompressor().once('close', decompressorClosed.resolve);
  },
}));

try {
  const { decodeCarryOverPage } = await import('../../page-codec.ts');
  const raw = Buffer.from('[]');
  const bytes = zlib.brotliCompressSync(raw);
  await fs.promises.writeFile(file, bytes);
  const controller = new AbortController();
  const decoding = decodeCarryOverPage(file, {
    file: 'page.json.br', firstSequence: 0, messageCount: 0,
    compressedBytes: bytes.length, uncompressedBytes: raw.length,
    sha256: crypto.createHash('sha256').update(raw).digest('hex'),
  }, controller.signal);
  let settled = false;
  void decoding.then(() => { settled = true; }, () => { settled = true; });
  await requested.promise;
  controller.abort();
  await decompressorClosed.promise;
  // The decoder has a turn to handle the decompressor error while open is still held.
  await new Promise<void>(resolve => setImmediate(resolve));
  const settledBeforeOpen = settled;
  await fs.promises.unlink(file);
  release.resolve();
  assert.equal(await opened.promise, 'ENOENT');
  await assert.rejects(decoding, { name: 'AbortError' });
  assert.equal(settledBeforeOpen, false, 'cancelled decode settled before the source open finished');
} finally {
  release.resolve();
  await fs.promises.rm(root, { recursive: true, force: true });
}
