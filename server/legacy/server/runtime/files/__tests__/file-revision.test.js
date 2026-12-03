import { afterEach, beforeEach, describe, expect, it } from 'bun:test';
import { constants, promises as fs } from 'fs';
import os from 'os';
import path from 'path';
import {
  FILE_CHANGED_DURING_READ,
  FILE_PATH_MUST_IDENTIFY_FILE,
  FILE_TOO_LARGE,
  getFileLockKey,
  getFileRevision,
  readVersionedFile,
  writeVersionedTextFile,
} from '../file-revision.ts';
import { isFileRevision } from '../../../../../../common/file-contracts.ts';

let directory;
let filePath;

beforeEach(async () => {
  directory = await fs.mkdtemp(path.join(os.tmpdir(), 'garcon-file-revision-'));
  filePath = path.join(directory, 'file.txt');
  await fs.writeFile(filePath, 'first\n', 'utf8');
});

afterEach(async () => {
  await fs.rm(directory, { recursive: true, force: true });
});

describe('file revision', () => {
  it('keeps a stable opaque revision for an unchanged file', async () => {
    const first = await getFileRevision(filePath);
    const second = await getFileRevision(filePath);

    expect(second).toBe(first);
    expect(isFileRevision(first)).toBe(true);
    expect(first).not.toContain(filePath);
  });

  it('changes the revision when content size changes', async () => {
    const first = await getFileRevision(filePath);
    await fs.writeFile(filePath, 'a longer second value\n', 'utf8');

    expect(await getFileRevision(filePath)).not.toBe(first);
  });

  it('changes the revision after an atomic same-size replacement', async () => {
    const first = await getFileRevision(filePath);
    const replacement = path.join(directory, 'replacement.txt');
    await fs.writeFile(replacement, 'other\n', 'utf8');
    await fs.rename(replacement, filePath);

    expect(await getFileRevision(filePath)).not.toBe(first);
  });

  it('uses one lock identity for hard-link aliases', async () => {
    const aliasPath = path.join(directory, 'alias.txt');
    await fs.link(filePath, aliasPath);

    expect(await getFileLockKey(aliasPath)).toBe(
      await getFileLockKey(filePath),
    );
  });

  it('anchors a write revision to the opened handle', async () => {
    const replacement = path.join(directory, 'replacement.txt');
    await fs.writeFile(replacement, 'external\n', 'utf8');

    const revision = await writeVersionedTextFile(filePath, 'submitted\n', {
      async openFile(targetPath) {
        const handle = await fs.open(targetPath, 'w');
        return {
          stat: (options) => handle.stat(options),
          async writeFile(content) {
            await handle.writeFile(content);
            await fs.rename(replacement, targetPath);
          },
          close: () => handle.close(),
        };
      },
    });

    expect(await fs.readFile(filePath, 'utf8')).toBe('external\n');
    expect(revision).not.toBe(await getFileRevision(filePath));
  });

  it('returns bytes with the revision from one stable handle', async () => {
    const result = await readVersionedFile(filePath);

    expect(result.bytes.toString('utf8')).toBe('first\n');
    expect(result.revision).toBe(await getFileRevision(filePath));
  });

  it.skipIf(process.platform === 'win32')('rejects named pipes without blocking', async () => {
    const fifoPath = path.join(directory, 'blocked.pipe');
    const mkfifo = Bun.spawn(['mkfifo', fifoPath], { stdout: 'ignore', stderr: 'ignore' });
    expect(await mkfifo.exited).toBe(0);

    const read = readVersionedFile(fifoPath);
    let timeout;
    const completedPromptly = await Promise.race([
      read.then(
        () => true,
        () => true,
      ),
      new Promise((resolve) => {
        timeout = setTimeout(() => resolve(false), 250);
      }),
    ]);
    clearTimeout(timeout);
    if (!completedPromptly) {
      const writer = await fs.open(
        fifoPath,
        constants.O_WRONLY | constants.O_NONBLOCK,
      ).catch(() => null);
      await writer?.close();
    }

    await expect(read).rejects.toMatchObject({
      code: FILE_PATH_MUST_IDENTIFY_FILE,
      status: 400,
      retryable: false,
    });
    expect(completedPromptly).toBe(true);
  });

  it('rejects oversized files before reading their contents', async () => {
    let readCall = 0;
    let closeCall = 0;
    const openFile = async () => ({
      async stat() {
        return {
          dev: 1n,
          ino: 2n,
          size: 6n,
          mtimeNs: 3n,
          ctimeNs: 4n,
          isFile: () => true,
        };
      },
      async readFile() {
        readCall += 1;
        return Buffer.from('value');
      },
      async close() {
        closeCall += 1;
      },
    });

    await expect(
      readVersionedFile(filePath, { maxBytes: 5, openFile }),
    ).rejects.toMatchObject({
      code: FILE_TOO_LARGE,
      status: 413,
      retryable: false,
    });
    expect(readCall).toBe(0);
    expect(closeCall).toBe(1);
  });

  it('fails with a retryable domain error after repeated unstable reads', async () => {
    let statCall = 0;
    let openCall = 0;
    let closeCall = 0;
    const openFile = async () => {
      openCall += 1;
      return {
        async stat() {
          statCall += 1;
          return {
            dev: 1n,
            ino: 2n,
            size: 3n,
            mtimeNs: BigInt(statCall),
            ctimeNs: BigInt(statCall),
            isFile: () => true,
          };
        },
        async readFile() {
          return Buffer.from('value');
        },
        async close() {
          closeCall += 1;
        },
      };
    };

    await expect(
      readVersionedFile(filePath, { maxAttempts: 2, openFile }),
    ).rejects.toMatchObject({
      code: FILE_CHANGED_DURING_READ,
      status: 409,
      retryable: true,
    });
    expect(openCall).toBe(2);
    expect(closeCall).toBe(2);
  });
});
