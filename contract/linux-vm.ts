// Linux VM sessions: a browser-hosted unkernel guest whose disk images and
// network reach the controller through one capability-scoped session.

import { isRecord } from './json.js';

export const LINUX_VM_DISTROS = ['alpine', 'debian'] as const;
export type LinuxVmDistro = (typeof LINUX_VM_DISTROS)[number];

export interface LinuxVmAsset {
  /** File name under the session's assets path. */
  readonly file: string;
  readonly size: number;
}

export interface LinuxVmDistroAsset extends LinuxVmAsset {
  readonly name: LinuxVmDistro;
}

export interface LinuxVmRelease {
  /** The unkernel release the controller serves, matching the bundled SDK. */
  readonly version: string;
  readonly kernel: LinuxVmAsset;
  readonly distros: readonly LinuxVmDistroAsset[];
}

export interface CreateLinuxVmSessionRequest {
  readonly executorId: string;
}

/**
 * A minted session. Its paths are relative to the server's base path and
 * carry the session capability, because the guest's disk reader and Wisp
 * client cannot attach credentials to their requests.
 */
export interface LinuxVmSession {
  readonly sessionId: string;
  readonly executorId: string;
  /** Directory of `release` files, ending with `/`. */
  readonly assetsPath: string;
  /** Wisp v1 WebSocket endpoint, ending with `/`. */
  readonly networkPath: string;
  readonly release: LinuxVmRelease;
}

const SESSION_ID = /^[0-9a-f]{64}$/;

function isAsset(value: unknown): value is LinuxVmAsset {
  return isRecord(value) && typeof value.file === 'string' && /^[a-z0-9][a-z0-9.-]*$/.test(value.file)
    && Number.isSafeInteger(value.size) && (value.size as number) > 0;
}

function isDistroAsset(value: unknown): value is LinuxVmDistroAsset {
  return isAsset(value) && LINUX_VM_DISTROS.includes((value as { name?: unknown }).name as LinuxVmDistro);
}

export function parseLinuxVmSession(value: unknown): LinuxVmSession | null {
  if (!isRecord(value) || typeof value.sessionId !== 'string' || !SESSION_ID.test(value.sessionId)
    || typeof value.executorId !== 'string' || value.executorId.length === 0
    || typeof value.assetsPath !== 'string' || !value.assetsPath.endsWith('/')
    || typeof value.networkPath !== 'string' || !value.networkPath.endsWith('/')) return null;
  const release = value.release;
  if (!isRecord(release) || typeof release.version !== 'string' || release.version.length === 0
    || !isAsset(release.kernel) || !Array.isArray(release.distros)
    || !release.distros.every(isDistroAsset)) return null;
  return value as unknown as LinuxVmSession;
}
