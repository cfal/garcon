import { promises as fs, type Dirent } from 'node:fs';
import path from 'node:path';
import type { ExecutionFileEntry } from '@garcon/server-agent-interface';
import type { FileTreeBreadcrumb, FileTreeEntry } from '../../../../../common/file-contracts.js';
import { DomainError } from '../../common/domain-error.js';
import { isProjectBoundaryError, resolveRealWithinCanonicalBase } from '../../common/path-boundary.js';
import { hasNodeErrorCode } from '../../common/errors.js';
import { toExecutorPath } from '../../common/executor-path.js';

const MAX_ENTRIES = 10_000;
const MAX_LIST_BYTES = 1024 * 1024;
const DIRECTORY_READ_CONCURRENCY = 16;
const SKIP_NAMES = new Set(['node_modules', 'dist', 'build', '.git', '.svn', '.hg']);

export function relativeFilePath(root: string, target: string): string {
  return toExecutorPath(path.relative(root, target));
}

export function fileBreadcrumbs(root: string, target: string): FileTreeBreadcrumb[] {
  const result = [{ name: path.basename(root) || root, path: toExecutorPath(root) }];
  let current = root;
  for (const segment of path.relative(root, target).split(path.sep).filter(Boolean)) {
    current = path.join(current, segment);
    result.push({ name: segment, path: toExecutorPath(current) });
  }
  return result;
}

function permissions(mode: number): string {
  return [6, 3, 0].map((shift) => {
    const bits = (mode >> shift) & 7;
    return `${bits & 4 ? 'r' : '-'}${bits & 2 ? 'w' : '-'}${bits & 1 ? 'x' : '-'}`;
  }).join('');
}

export async function readFileDirectory(root: string, directory: string, signal?: AbortSignal): Promise<FileTreeEntry[]> {
  return readDirectory(root, directory, 'all', signal);
}

export async function readDirectoryCandidates(root: string, directory: string, signal?: AbortSignal): Promise<ExecutionFileEntry[]> {
  return (await readDirectory(root, directory, 'directories', signal))
    .map(({ name, path: itemPath }) => ({ name, path: itemPath, type: 'directory' }));
}

async function readDirectory(root: string, directory: string, selection: 'all' | 'directories', signal?: AbortSignal): Promise<FileTreeEntry[]> {
  const entries: FileTreeEntry[] = [];
  const batch: Dirent[] = [];
  let bytes = 0;
  // Batches bound metadata allocation before the encoded-byte check.
  async function readBatch(): Promise<void> {
    const items = await Promise.all(batch.map(async (entry): Promise<FileTreeEntry | null> => {
      signal?.throwIfAborted();
      const candidate = path.join(directory, entry.name);
      let stat;
      try {
        await resolveRealWithinCanonicalBase(root, candidate);
        stat = await fs.stat(candidate);
      } catch (error) {
        signal?.throwIfAborted();
        if (isSkippableEntryError(error)) return null;
        throw error;
      }
      signal?.throwIfAborted();
      if (!stat.isFile() && !stat.isDirectory()) return null;
      if (selection === 'directories' && !stat.isDirectory()) return null;
      return {
        name: entry.name, path: toExecutorPath(candidate), relativePath: relativeFilePath(root, candidate),
        type: stat.isDirectory() ? 'directory' : 'file', size: stat.size,
        modified: stat.mtime.toISOString(), permissionsRwx: permissions(stat.mode),
      };
    }));
    for (const item of items) {
      if (!item) continue;
      bytes += Buffer.byteLength(JSON.stringify(item));
      if (entries.length >= MAX_ENTRIES || bytes > MAX_LIST_BYTES) {
        throw new DomainError('FILE_LIST_TOO_LARGE', 'Directory contains too many entries to display', 413);
      }
      entries.push(item);
    }
    batch.length = 0;
  }
  signal?.throwIfAborted();
  const handle = await fs.opendir(directory);
  for await (const entry of handle) {
    signal?.throwIfAborted();
    if (selection === 'directories' && (SKIP_NAMES.has(entry.name) || (!entry.isDirectory() && !entry.isSymbolicLink()))) continue;
    batch.push(entry);
    if (batch.length === DIRECTORY_READ_CONCURRENCY) await readBatch();
  }
  if (batch.length) await readBatch();
  signal?.throwIfAborted();
  return entries.sort((a, b) => a.type === b.type ? a.name.localeCompare(b.name) : a.type === 'directory' ? -1 : 1);
}

function isSkippableEntryError(error: unknown): boolean {
  return isProjectBoundaryError(error)
    || ['EACCES', 'EPERM', 'ENOENT', 'ENOTDIR', 'ELOOP', 'ENOTCONN', 'ESTALE', 'EBUSY'].some((code) => hasNodeErrorCode(error, code));
}

export async function listProjectFiles(root: string, signal?: AbortSignal): Promise<{ files: ExecutionFileEntry[]; truncated: boolean }> {
  const files: ExecutionFileEntry[] = [];
  let bytes = 0;
  let visited = 0;
  let truncated = false;
  async function visit(directory: string, depth: number): Promise<void> {
    const handle = await fs.opendir(directory);
    for await (const entry of handle) {
      signal?.throwIfAborted();
      if (truncated) return;
      if (++visited > MAX_ENTRIES * 4) { truncated = true; return; }
      if (SKIP_NAMES.has(entry.name)) continue;
      const candidate = path.join(directory, entry.name);
      if (entry.isDirectory() && depth < 10) {
        try {
          await resolveRealWithinCanonicalBase(root, candidate);
          await visit(candidate, depth + 1);
        } catch (error) {
          signal?.throwIfAborted();
          if (!isSkippableEntryError(error)) throw error;
        }
      } else if (entry.isFile()) {
        const item: ExecutionFileEntry = { name: entry.name, path: toExecutorPath(candidate), relativePath: relativeFilePath(root, candidate), type: 'file' };
        const length = Buffer.byteLength(JSON.stringify(item));
        if (files.length >= MAX_ENTRIES || bytes + length > MAX_LIST_BYTES) { truncated = true; return; }
        bytes += length;
        files.push(item);
      }
    }
  }
  await visit(root, 0);
  files.sort((a, b) => a.path.localeCompare(b.path));
  return { files, truncated };
}
