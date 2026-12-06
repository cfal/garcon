import crypto from 'node:crypto';
import { mkdirSync, renameSync, rmdirSync, rmSync } from 'node:fs';
import { lstat, readdir, rm } from 'node:fs/promises';
import path from 'node:path';
import { hasNodeErrorCode } from '../../common/errors.js';
import { createLogger } from '../../common/log.js';
import { lstatIfExists } from './file-stat.js';

// Deleted chat directories wait here for asynchronous removal. The leading dot keeps it
// outside CHAT_DIRECTORY_PATTERN.
const TRASH_DIRECTORY = '.trash';
const logger = createLogger('ledger:store');

export class LedgerTrash {
  readonly #rootDirectory: string;
  readonly #removals = new Set<Promise<void>>();
  #sealed = false;

  constructor(rootDirectory: string) {
    this.#rootDirectory = rootDirectory;
  }

  // A rename within the ledger root is constant-time, so the chat's files disappear at
  // once, while unlinking a large ledger can take the filesystem a noticeable time, so the
  // removal runs off the event loop.
  discardDirectory(name: string): void {
    const target = this.moveToTrash(name);
    if (target) this.#track(this.#removeDeleted(target));
  }

  moveToTrash(name: string): string | null {
    if (this.#sealed) throw new Error('Ledger trash is sealed');
    const target = path.join(this.#trashDirectory(), `${name}-${crypto.randomUUID()}`);
    try {
      renameSync(path.join(this.#rootDirectory, name), target);
      return target;
    } catch (error) {
      if (hasNodeErrorCode(error, 'ENOENT')) return null;
      throw error;
    }
  }

  sweep(): void {
    this.#track(this.#sweepTrash());
  }

  async finish(): Promise<void> {
    this.#sealed = true;
    await this.wait();
    this.#removeEmptyTrash();
  }

  async wait(): Promise<void> {
    await Promise.all(this.#removals);
  }

  // Replaces anything but a real directory at the trash path, so removal never follows a link
  // out of the ledger root.
  #trashDirectory(): string {
    const trash = path.join(this.#rootDirectory, TRASH_DIRECTORY);
    const stats = lstatIfExists(trash);
    if (stats?.isDirectory()) return trash;
    if (stats) rmSync(trash, { force: true });
    mkdirSync(trash, { mode: 0o700 });
    return trash;
  }

  async #sweepTrash(): Promise<void> {
    const trash = path.join(this.#rootDirectory, TRASH_DIRECTORY);
    const stats = await lstat(trash).catch(() => null);
    if (!stats?.isDirectory()) return;
    const entries = await readdir(trash).catch(() => []);
    for (const entry of entries) await this.#removeDeleted(path.join(trash, entry));
    this.#removeEmptyTrash();
  }

  #track(task: Promise<void>): void {
    this.#removals.add(task);
    void task.finally(() => this.#removals.delete(task));
  }

  #removeEmptyTrash(): void {
    try {
      // Each rename and its destination setup are synchronous on this loop.
      rmdirSync(path.join(this.#rootDirectory, TRASH_DIRECTORY));
    } catch (error) {
      if (hasNodeErrorCode(error, 'ENOENT') || hasNodeErrorCode(error, 'ENOTEMPTY')
        || hasNodeErrorCode(error, 'EEXIST') || hasNodeErrorCode(error, 'ENOTDIR')) return;
      logger.warn('Could not remove empty ledger trash', error);
    }
  }

  async #removeDeleted(target: string): Promise<void> {
    try {
      await rm(target, { recursive: true, force: true });
    } catch (error) {
      logger.warn('Deleted transcript ledger removal failed; it is retried on the next start', error);
    }
  }
}
