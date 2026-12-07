import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { realpath, stat } from 'node:fs/promises';
import { isAbsolute, relative, sep } from 'node:path';
import type { FileRevision } from '../../contract/file-contracts.js';

export function hasNodeErrorCode(error: unknown, code: string): boolean {
  return typeof error === 'object' && error !== null && 'code' in error && error.code === code;
}

export function descriptorPathsDirectory(): string | null {
  return process.platform === 'linux' && existsSync('/proc/self/fd') ? '/proc/self/fd' : null;
}

export async function assertRealWithinBase(base: string, target: string): Promise<void> {
  const path = relative(await realpath(base), await realpath(target));
  if (path === '..' || path.startsWith(`..${sep}`) || isAbsolute(path)) {
    throw new Error('Path is outside the project base');
  }
}

export async function getFileRevision(path: string): Promise<FileRevision> {
  const info = await stat(path, { bigint: true });
  if (!info.isFile()) throw new Error(`Not a file: ${path}`);
  const fields = [info.dev, info.ino, info.size, info.mtimeNs, info.ctimeNs].join(':');
  return `v1:${createHash('sha256').update(fields).digest('base64url')}`;
}
