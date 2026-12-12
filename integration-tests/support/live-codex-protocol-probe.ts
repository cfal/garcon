import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { IntegrationDirectories } from './integration-fixture.js';

const FORWARDER_PATH = fileURLToPath(
  new URL('./live-codex-protocol-forwarder.ts', import.meta.url),
);
const PROTOCOL_PROBE_TIMEOUT_MS = 90_000;

export interface LiveCodexProtocolProbe {
  prepareWorkspace(directories: IntegrationDirectories): Promise<void>;
  readApprovalRequests(): Promise<string[]>;
  readApprovalRequestDetails(): Promise<LiveCodexApprovalRequest[]>;
  readResolvedApprovalIndexes(): Promise<number[]>;
  readCommandItemIds(): Promise<string[]>;
  readCompletedCommandItemIds(): Promise<string[]>;
  readTurnClients(): Promise<Map<string, number>>;
  readClientExits(): Promise<Map<number, number>>;
  waitForApprovalRequest(count?: number): Promise<string>;
  waitForTurnCompletion(timeoutMs: number): Promise<void>;
}

export interface LiveCodexApprovalRequest {
  readonly method: string;
  readonly requestIdDigest: string;
  readonly appServerPid: number;
  readonly approvalId: string | null;
  readonly itemId: string | null;
  readonly kind: string | null;
}

interface LiveCodexProbeEntry {
  type: 'approval-request' | 'command-item' | 'completed-command-item' | 'approval-resolved' | 'turn-started' | 'turn-completed' | 'client-exit';
  approvalIndex?: number;
  method?: string;
  requestIdDigest?: string;
  appServerPid?: number;
  approvalId?: string | null;
  itemId?: string | null;
  kind?: string | null;
  threadId?: string;
  pid?: number;
  code?: number;
}

async function readProbeEntries(path: string): Promise<LiveCodexProbeEntry[]> {
  try {
    return (await readFile(path, 'utf8'))
      .split('\n')
      .filter(Boolean)
      .flatMap((line) => {
        try {
          return [JSON.parse(line) as LiveCodexProbeEntry];
        } catch {
          return [];
        }
      });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
    throw error;
  }
}

export function createLiveCodexProtocolProbe(
  serverEnvironment: Record<string, string>,
  options: { chatIdSteerAfterCommandStarts?: readonly string[]; observeTerminal?: boolean } = {},
): LiveCodexProtocolProbe {
  const realBinary = serverEnvironment.GARCON_CODEX_CLI;
  if (!realBinary) throw new Error('Live Codex protocol probe requires the Codex binary.');
  let approvalPath = '';

  async function readApprovalRequests(): Promise<string[]> {
    return (await readApprovalRequestDetails()).map((entry) => entry.method);
  }

  async function readApprovalRequestDetails(): Promise<LiveCodexApprovalRequest[]> {
    return (await readProbeEntries(approvalPath)).flatMap((entry) => {
      if (entry.type !== 'approval-request' || typeof entry.method !== 'string'
        || typeof entry.requestIdDigest !== 'string' || entry.appServerPid === undefined) return [];
      return [{
        method: entry.method,
        requestIdDigest: entry.requestIdDigest,
        appServerPid: entry.appServerPid,
        approvalId: typeof entry.approvalId === 'string' ? entry.approvalId : null,
        itemId: typeof entry.itemId === 'string' ? entry.itemId : null,
        kind: typeof entry.kind === 'string' ? entry.kind : null,
      }];
    });
  }

  return {
    async prepareWorkspace(directories) {
      const wrapperPath = join(directories.root, 'codex-protocol-probe');
      approvalPath = join(directories.root, 'codex-approval-requests');
      await writeFile(wrapperPath, `#!/usr/bin/env bash
exec "$GARCON_LIVE_CODEX_BUN_BINARY" "$GARCON_LIVE_CODEX_FORWARDER" "$@"
`, { mode: 0o700 });
      serverEnvironment.GARCON_LIVE_CODEX_BUN_BINARY = process.execPath;
      serverEnvironment.GARCON_LIVE_CODEX_FORWARDER = FORWARDER_PATH;
      serverEnvironment.GARCON_LIVE_CODEX_REAL_BINARY = realBinary;
      serverEnvironment.GARCON_LIVE_CODEX_APPROVAL_PATH = approvalPath;
      if (options.observeTerminal) serverEnvironment.GARCON_LIVE_CODEX_OBSERVE_TERMINAL = '1';
      if (options.chatIdSteerAfterCommandStarts?.length) {
        serverEnvironment.GARCON_LIVE_CODEX_CHAT_ID_STEER_GATES = JSON.stringify(options.chatIdSteerAfterCommandStarts);
      }
      serverEnvironment.GARCON_CODEX_CLI = wrapperPath;
    },
    readApprovalRequests,
    readApprovalRequestDetails,
    async readResolvedApprovalIndexes() {
      return (await readProbeEntries(approvalPath)).flatMap((entry) => (
        entry.type === 'approval-resolved' && typeof entry.approvalIndex === 'number'
          ? [entry.approvalIndex]
          : []
      ));
    },
    async readCommandItemIds() {
      return (await readProbeEntries(approvalPath)).flatMap((entry) => (
        entry.type === 'command-item' && typeof entry.itemId === 'string'
          ? [entry.itemId]
          : []
      ));
    },
    async readCompletedCommandItemIds() {
      return (await readProbeEntries(approvalPath)).flatMap((entry) => (
        entry.type === 'completed-command-item' && typeof entry.itemId === 'string'
          ? [entry.itemId]
          : []
      ));
    },
    async readTurnClients() {
      return new Map((await readProbeEntries(approvalPath)).flatMap((entry) => (
        entry.type === 'turn-started' && typeof entry.threadId === 'string' && typeof entry.pid === 'number'
          ? [[entry.threadId, entry.pid] as const]
          : []
      )));
    },
    async readClientExits() {
      return new Map((await readProbeEntries(approvalPath)).flatMap(entry => (
        entry.type === 'client-exit' && typeof entry.pid === 'number' && typeof entry.code === 'number'
          ? [[entry.pid, entry.code] as const]
          : []
      )));
    },
    async waitForApprovalRequest(count = 1) {
      const deadline = Date.now() + PROTOCOL_PROBE_TIMEOUT_MS;
      while (Date.now() < deadline) {
        const requests = await readApprovalRequests();
        if (requests.length >= count) return requests[count - 1]!;
        await Bun.sleep(25);
      }
      throw new Error('Timed out waiting for a live Codex approval request.');
    },
    async waitForTurnCompletion(timeoutMs) {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        if ((await readProbeEntries(approvalPath)).some(entry => entry.type === 'turn-completed')) return;
        await Bun.sleep(25);
      }
      throw new Error('Timed out waiting for a live Codex terminal frame.');
    },
  };
}
