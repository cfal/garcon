import { createHash } from 'crypto';
import { constants, promises as fs, type BigIntStats } from 'fs';
import { DomainError } from '../../common/domain-error.js';
import { hasNodeErrorCode } from '../../common/errors.js';
import {
  MAX_FILE_VIEW_BYTES,
  type FileRevision,
} from '../../../../../common/file-contracts.ts';

export const FILE_CHANGED_DURING_READ = 'FILE_CHANGED_DURING_READ';
export const FILE_PATH_MUST_IDENTIFY_FILE = 'FILE_PATH_MUST_IDENTIFY_FILE';
export const FILE_TOO_LARGE = 'FILE_TOO_LARGE';

export class FileChangedDuringReadError extends DomainError {
  constructor() {
    super(
      FILE_CHANGED_DURING_READ,
      'File changed repeatedly while it was being read',
      409,
      true,
    );
    this.name = 'FileChangedDuringReadError';
  }
}

export class FilePathMustIdentifyFileError extends DomainError {
  constructor() {
    super(
      FILE_PATH_MUST_IDENTIFY_FILE,
      'File path must identify a file',
      400,
      false,
    );
    this.name = 'FilePathMustIdentifyFileError';
  }
}

export class FileTooLargeError extends DomainError {
  constructor(maxBytes: number) {
    super(
      FILE_TOO_LARGE,
      `File exceeds the ${maxBytes / (1024 * 1024)} MB viewer limit`,
      413,
      false,
    );
    this.name = 'FileTooLargeError';
  }
}

interface VersionedReadHandle {
  stat(options: { bigint: true }): Promise<BigIntStats>;
  readFile(): Promise<Buffer>;
  close(): Promise<void>;
}

interface VersionedReadOptions {
  maxAttempts?: number;
  maxBytes?: number;
  openFile?: (filePath: string) => Promise<VersionedReadHandle>;
}

interface VersionedWriteHandle {
  stat(options: { bigint: true }): Promise<BigIntStats>;
  writeFile(content: string): Promise<void>;
  close(): Promise<void>;
}

interface VersionedWriteOptions {
  openFile?: (filePath: string) => Promise<VersionedWriteHandle>;
}

export function revisionFromStat(stat: BigIntStats): FileRevision {
  const source = [stat.dev, stat.ino, stat.size, stat.mtimeNs, stat.ctimeNs]
    .map(String)
    .join(':');
  const digest = createHash('sha256').update(source).digest('base64url');
  return `v1:${digest}`;
}

function revisionForFileStat(stat: BigIntStats): FileRevision {
  if (!stat.isFile()) throw new FilePathMustIdentifyFileError();
  return revisionFromStat(stat);
}

export async function getFileRevision(
  filePath: string,
): Promise<FileRevision> {
  return revisionForFileStat(await fs.stat(filePath, { bigint: true }));
}

export async function getFileRevisionOrMissing(
  filePath: string,
): Promise<FileRevision | null> {
  try {
    return await getFileRevision(filePath);
  } catch (error) {
    if (
      hasNodeErrorCode(error, 'ENOENT') ||
      hasNodeErrorCode(error, 'ENOTDIR')
    ) {
      return null;
    }
    throw error;
  }
}

export async function getFileLockKey(filePath: string): Promise<string> {
  try {
    const stat = await fs.stat(filePath, { bigint: true });
    revisionForFileStat(stat);
    return `inode:${stat.dev}:${stat.ino}`;
  } catch (error) {
    if (
      hasNodeErrorCode(error, 'ENOENT') ||
      hasNodeErrorCode(error, 'ENOTDIR')
    ) {
      return `path:${filePath}`;
    }
    throw error;
  }
}

export async function writeVersionedTextFile(
  filePath: string,
  content: string,
  options: VersionedWriteOptions = {},
): Promise<FileRevision> {
  const openFile =
    options.openFile ??
    (async (targetPath: string): Promise<VersionedWriteHandle> =>
      fs.open(
        targetPath,
        constants.O_WRONLY |
          constants.O_CREAT |
          constants.O_TRUNC |
          constants.O_NOFOLLOW,
        0o666,
      ));
  const handle = await openFile(filePath);
  try {
    try {
      await handle.writeFile(content);
      return revisionForFileStat(await handle.stat({ bigint: true }));
    } finally {
      await handle.close();
    }
  } catch (error) {
    throw new DomainError('FILE_SAVE_OUTCOME_UNKNOWN', 'Save could not be confirmed. Reload the file before saving again.', 503, false, { cause: error });
  }
}

export async function readVersionedFile(
  filePath: string,
  options: VersionedReadOptions = {},
): Promise<{ bytes: Buffer; revision: FileRevision }> {
  const maxAttempts = options.maxAttempts ?? 3;
  const maxBytes = options.maxBytes ?? MAX_FILE_VIEW_BYTES;
  const openFile =
    options.openFile ??
    (async (targetPath: string): Promise<VersionedReadHandle> => {
      const handle = await fs.open(targetPath, constants.O_RDONLY | constants.O_NONBLOCK);
      return {
        stat: (statOptions) => handle.stat(statOptions),
        close: () => handle.close(),
        readFile: async () => {
          const chunks: Buffer[] = [];
          let size = 0;
          while (true) {
            const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, maxBytes - size + 1));
            const { bytesRead } = await handle.read(chunk, 0, chunk.length, null);
            if (!bytesRead) return Buffer.concat(chunks, size);
            size += bytesRead;
            if (size > maxBytes) throw new FileTooLargeError(maxBytes);
            chunks.push(chunk.subarray(0, bytesRead));
          }
        },
      };
    });

  for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
    const handle = await openFile(filePath);
    try {
      const beforeStat = await handle.stat({ bigint: true });
      const before = revisionForFileStat(beforeStat);
      if (beforeStat.size > BigInt(maxBytes)) throw new FileTooLargeError(maxBytes);
      const bytes = await handle.readFile();
      const after = revisionForFileStat(await handle.stat({ bigint: true }));
      if (before === after) return { bytes, revision: after };
    } finally {
      await handle.close();
    }
  }

  throw new FileChangedDuringReadError();
}
