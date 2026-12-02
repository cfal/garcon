import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { IntegrationDirectories } from './integration-fixture.js';
import type { ObservedLedgerRow } from './ledger-observations.js';

const FORWARDER_PATH = fileURLToPath(
  new URL('./live-claude-protocol-forwarder.ts', import.meta.url),
);
const PROTOCOL_PROBE_TIMEOUT_MS = 90_000;

export interface LiveClaudeProtocolProbe {
  prepareWorkspace(directories: IntegrationDirectories): Promise<void>;
  readInterruptReceipts(): Promise<LiveClaudeInterruptReceipt[]>;
  readContextObservations(): Promise<LiveClaudeContextObservation[]>;
  waitForAssistantHeld(): Promise<void>;
  releaseHeldAssistant(): Promise<void>;
  observeLedger(path: string): Promise<void>;
  readLedgerObservations(): Promise<LiveClaudeLedgerObservation[]>;
  waitForInputStarted(count?: number): Promise<string>;
  waitForInterruptReceipt(count?: number): Promise<LiveClaudeInterruptReceipt>;
  waitForTerminal(
    count?: number,
  ): Promise<{
    reason: 'aborted_streaming' | 'aborted_tools';
    userMessageUuid: string | null;
  }>;
}

export type LiveClaudeContextObservation =
  | { type: 'context-window'; processId: number; model: string; source: string; window: number }
  | { type: 'flag-environment'; processId: number; keys: string[] }
  | { type: 'compact-boundary'; processId: number };

export type LiveClaudeLedgerObservation =
  | { kind: 'spawn'; rows: ObservedLedgerRow[] }
  | { kind: 'input'; input: string; rows: ObservedLedgerRow[] };

interface LiveClaudeProtocolProbeOptions {
  readonly flagEnvironment?: Record<string, string>;
  readonly invalidateContextUsage?: boolean;
  readonly holdAssistantContent?: string;
  readonly observeLedger?: boolean;
  readonly rejectStartMarker?: string;
}

export interface LiveClaudeInterruptReceipt {
  cancelledCount: number;
  stillQueuedCount: number;
}

interface LiveClaudeProbeEntry {
  type: 'started' | 'terminal' | 'interrupt-receipt' | 'assistant-held';
  commandUuid?: string;
  reason?: 'aborted_streaming' | 'aborted_tools';
  userMessageUuid?: string | null;
  cancelledCount?: number;
  stillQueuedCount?: number;
}

async function readProbeEntries(path: string): Promise<LiveClaudeProbeEntry[]> {
  try {
    return (await readFile(path, 'utf8'))
      .split('\n')
      .filter(Boolean)
      .flatMap((line) => {
        try {
          return [JSON.parse(line) as LiveClaudeProbeEntry];
        } catch {
          return [];
        }
      });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
    throw error;
  }
}

// The forwarder appends each record as one line while the test polls, so the
// segment after the last newline may be a record that is still being written.
function completeJsonLines<T>(text: string): T[] {
  const lines = text.split('\n');
  lines.pop();
  return lines.filter(Boolean).map((line) => JSON.parse(line) as T);
}

async function waitForProbeEntry<T extends LiveClaudeProbeEntry>(
  path: () => string,
  predicate: (entry: LiveClaudeProbeEntry) => entry is T,
  count: number,
  label: string,
): Promise<T> {
  const deadline = Date.now() + PROTOCOL_PROBE_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const matches = (await readProbeEntries(path())).filter(predicate);
    if (matches.length >= count) return matches[count - 1]!;
    await Bun.sleep(25);
  }
  throw new Error(`Timed out waiting for live Claude protocol ${label}.`);
}

export function createLiveClaudeProtocolProbe(
  serverEnvironment: Record<string, string>,
  options: LiveClaudeProtocolProbeOptions = {},
): LiveClaudeProtocolProbe {
  const realBinary = serverEnvironment.CLAUDE_BINARY;
  if (!realBinary) throw new Error('Live Claude protocol probe requires the Claude binary.');
  let startedPath = '';
  let terminalReasonPath = '';
  let interruptReceiptPath = '';
  let contextPath = '';
  let assistantHeldPath = '';
  let assistantReleasePath = '';
  let ledgerAddressPath = '';
  let ledgerObservationsPath = '';

  return {
    async prepareWorkspace(directories) {
      const wrapperPath = join(directories.root, 'claude-protocol-probe');
      startedPath = join(directories.root, 'claude-started-inputs');
      terminalReasonPath = join(directories.root, 'claude-terminal-results');
      interruptReceiptPath = join(directories.root, 'claude-interrupt-receipts');
      contextPath = join(directories.root, 'claude-context-observations');
      assistantHeldPath = join(directories.root, 'claude-assistant-held');
      assistantReleasePath = join(directories.root, 'claude-assistant-release');
      ledgerAddressPath = join(directories.root, 'claude-ledger-address');
      ledgerObservationsPath = join(directories.root, 'claude-ledger-observations');
      await writeFile(wrapperPath, `#!/usr/bin/env bash
exec "$GARCON_LIVE_CLAUDE_BUN_BINARY" "$GARCON_LIVE_CLAUDE_FORWARDER" "$@"
`, { mode: 0o700 });
      serverEnvironment.GARCON_LIVE_CLAUDE_BUN_BINARY = process.execPath;
      serverEnvironment.GARCON_LIVE_CLAUDE_FORWARDER = FORWARDER_PATH;
      serverEnvironment.GARCON_LIVE_CLAUDE_REAL_BINARY = realBinary;
      serverEnvironment.GARCON_LIVE_CLAUDE_STARTED_PATH = startedPath;
      serverEnvironment.GARCON_LIVE_CLAUDE_TERMINAL_REASON_PATH = terminalReasonPath;
      serverEnvironment.GARCON_LIVE_CLAUDE_INTERRUPT_RECEIPT_PATH = interruptReceiptPath;
      serverEnvironment.GARCON_LIVE_CLAUDE_CONTEXT_PATH = contextPath;
      if (options.flagEnvironment) {
        serverEnvironment.GARCON_LIVE_CLAUDE_FLAG_ENV = JSON.stringify(options.flagEnvironment);
      }
      if (options.invalidateContextUsage) serverEnvironment.GARCON_LIVE_CLAUDE_INVALID_CONTEXT = '1';
      if (options.holdAssistantContent !== undefined) {
        serverEnvironment.GARCON_LIVE_CLAUDE_HOLD_ASSISTANT = options.holdAssistantContent;
        serverEnvironment.GARCON_LIVE_CLAUDE_ASSISTANT_HELD_PATH = assistantHeldPath;
        serverEnvironment.GARCON_LIVE_CLAUDE_ASSISTANT_RELEASE_PATH = assistantReleasePath;
      }
      if (options.observeLedger) {
        serverEnvironment.GARCON_LIVE_CLAUDE_LEDGER_ADDRESS = ledgerAddressPath;
        serverEnvironment.GARCON_LIVE_CLAUDE_LEDGER_OBSERVATIONS = ledgerObservationsPath;
      }
      if (options.rejectStartMarker !== undefined) {
        serverEnvironment.GARCON_LIVE_CLAUDE_REJECT_START = options.rejectStartMarker;
      }
      serverEnvironment.CLAUDE_BINARY = wrapperPath;
    },
    async observeLedger(path) {
      await writeFile(ledgerAddressPath, path);
    },
    async readLedgerObservations() {
      return completeJsonLines<LiveClaudeLedgerObservation>(
        await readFile(ledgerObservationsPath, 'utf8'),
      );
    },
    async waitForAssistantHeld() {
      await waitForProbeEntry(
        () => assistantHeldPath,
        (entry): entry is LiveClaudeProbeEntry => entry.type === 'assistant-held',
        1,
        'held assistant output',
      );
    },
    async releaseHeldAssistant() {
      await writeFile(assistantReleasePath, 'release');
    },
    async readContextObservations() {
      try {
        return completeJsonLines<LiveClaudeContextObservation>(await readFile(contextPath, 'utf8'));
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
        throw error;
      }
    },
    async readInterruptReceipts() {
      return (await readProbeEntries(interruptReceiptPath))
        .filter((
          entry,
        ): entry is LiveClaudeProbeEntry & {
          cancelledCount: number;
          stillQueuedCount: number;
        } =>
          entry.type === 'interrupt-receipt'
          && typeof entry.cancelledCount === 'number'
          && typeof entry.stillQueuedCount === 'number')
        .map((entry) => ({
          cancelledCount: entry.cancelledCount,
          stillQueuedCount: entry.stillQueuedCount,
        }));
    },
    waitForInputStarted(count = 1) {
      return waitForProbeEntry(
        () => startedPath,
        (entry): entry is LiveClaudeProbeEntry & { commandUuid: string } =>
          entry.type === 'started' && typeof entry.commandUuid === 'string',
        count,
        'input start',
      ).then((entry) => entry.commandUuid);
    },
    waitForInterruptReceipt(count = 1) {
      return waitForProbeEntry(
        () => interruptReceiptPath,
        (
          entry,
        ): entry is LiveClaudeProbeEntry & {
          cancelledCount: number;
          stillQueuedCount: number;
        } =>
          entry.type === 'interrupt-receipt'
          && typeof entry.cancelledCount === 'number'
          && typeof entry.stillQueuedCount === 'number',
        count,
        'interrupt receipt',
      ).then((entry) => ({
        cancelledCount: entry.cancelledCount,
        stillQueuedCount: entry.stillQueuedCount,
      }));
    },
    waitForTerminal(count = 1) {
      return waitForProbeEntry(
        () => terminalReasonPath,
        (
          entry,
        ): entry is LiveClaudeProbeEntry & {
          reason: 'aborted_streaming' | 'aborted_tools';
          userMessageUuid: string | null;
        } =>
          entry.type === 'terminal'
          && (entry.reason === 'aborted_streaming' || entry.reason === 'aborted_tools')
          && (typeof entry.userMessageUuid === 'string' || entry.userMessageUuid === null),
        count,
        'terminal result',
      ).then((entry) => ({
        reason: entry.reason,
        userMessageUuid: entry.userMessageUuid,
      }));
    },
  };
}
