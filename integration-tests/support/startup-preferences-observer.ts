import type { StartChatCommandRequest, StartChatCommandResponse } from '../../common/chat-command-contracts.js';
import { effectiveExecutorId } from '../../common/executors.js';
import type { RemoteSettingsSnapshot } from '../../common/settings.js';
import { Deferred, withTimeout } from './deferred.js';

type Selection = {
  executorId: string;
  agentId: string;
  model: string | null;
  apiProviderId: string | null;
  modelEndpointId: string | null;
};

export function startupSelection(request: StartChatCommandRequest, executorId: string, accepted?: StartChatCommandResponse): Selection {
  const chat = accepted?.chat;
  return {
    executorId: effectiveExecutorId(chat ? chat.executorId : request.executorId ?? executorId),
    agentId: chat?.agentId ?? request.agentId,
    model: chat ? chat.model : request.model,
    apiProviderId: (chat ? chat.apiProviderId : request.apiProviderId) ?? null,
    modelEndpointId: (chat ? chat.modelEndpointId : request.modelEndpointId) ?? null,
  };
}

export function matchesStartupSelection(snapshot: RemoteSettingsSnapshot, selection: Selection): boolean {
  const recent = snapshot.recentAgentSettings[0];
  return recent !== undefined
    && effectiveExecutorId(recent.executorId) === selection.executorId
    && recent.agentId === selection.agentId
    && recent.model === selection.model
    && recent.apiProviderId === selection.apiProviderId
    && recent.modelEndpointId === selection.modelEndpointId;
}

export interface SettingsPublication {
  count: number;
  matches: (ordered: readonly RemoteSettingsSnapshot[], before: RemoteSettingsSnapshot) => boolean;
  detail: unknown;
}

const activeWriters = new WeakMap<object, Set<string>>();

export async function observeExclusiveSettingsWriter<T>(
  test: object,
  controller: string,
  observe: () => Promise<T>,
): Promise<T> {
  const writers = activeWriters.get(test) ?? new Set<string>();
  activeWriters.set(test, writers);
  if (writers.has(controller)) throw new Error('Concurrent startup preferences writers must be observed as a batch');
  writers.add(controller);
  try {
    return await observe();
  } finally {
    writers.delete(controller);
  }
}

interface PendingPublication {
  label: string;
  done: Deferred<void>;
  before?: RemoteSettingsSnapshot;
  publication?: SettingsPublication;
  snapshots: Map<number, RemoteSettingsSnapshot>;
  latestSeen?: number;
  unknown?: true;
}

export class StartupPreferencesObserver {
  readonly #pending = new Set<PendingPublication>();
  readonly #closed = new Deferred<void>();
  #dispatching = false;
  #closing = false;
  #drained: Promise<void> | undefined;

  constructor(
    private readonly generation: number,
    private readonly readSettings: () => Promise<RemoteSettingsSnapshot>,
    private readonly describe: (value: unknown) => string,
  ) {}

  async observe<T>(
    label: string,
    send: () => Promise<T>,
    expected: (result: T, before: RemoteSettingsSnapshot) => SettingsPublication | null,
    isRefusal: (error: unknown) => boolean,
  ): Promise<T> {
    if (this.#closing || this.#closed.settled) throw new Error('Cannot observe startup preferences on a closing socket');
    if (this.#dispatching) throw new Error('Concurrent startup preferences writers must be observed as a batch');
    const item: PendingPublication = { label, done: new Deferred<void>(), snapshots: new Map() };
    this.#dispatching = true;
    this.#pending.add(item);
    try {
      item.before = await this.readSettings();
      if (this.#closed.settled) throw new Error('Socket closed before interactive start dispatch');
      let result: T;
      try {
        result = await send();
      } catch (error) {
        if (!isRefusal(error)) item.unknown = true;
        throw error;
      }
      item.publication = expected(result, item.before) ?? undefined;
      if (item.publication) this.#match(item);
      return result;
    } finally {
      this.#dispatching = false;
      if (!item.publication && !item.unknown) this.#finish(item);
    }
  }

  receive(snapshot: RemoteSettingsSnapshot): void {
    for (const item of this.#pending) {
      if (!item.before || snapshot.version <= item.before.version) continue;
      item.latestSeen = Math.max(item.latestSeen ?? 0, snapshot.version);
      if (item.publication && snapshot.version > item.before.version + item.publication.count) continue;
      item.snapshots.set(snapshot.version, snapshot);
      this.#match(item);
    }
  }

  closed(): void {
    this.#closed.resolve();
  }

  prepareClose(): Promise<void> | undefined {
    this.#closing = true;
    if (this.#pending.size) this.#drained ??= this.drain();
    return this.#drained;
  }

  async drain(timeoutMs = 5_000): Promise<void> {
    const pending = [...this.#pending];
    if (!pending.length) return;
    const finished = Promise.all(pending.map(item => item.done.promise));
    try {
      await withTimeout(Promise.race([
        finished,
        this.#closed.promise.then(() => {
          if (pending.some(item => !item.done.settled)) throw new Error('socket closed before publication');
        }),
      ]), timeoutMs, () => 'timed out before publication');
    } catch (error) {
      const missing = pending.filter(item => !item.done.settled);
      const persisted = await withTimeout(this.readSettings(), 2_000, () => 'settings diagnostic timed out').catch(() => null);
      throw new Error(`Startup preferences on socket generation ${this.generation}: ${String(error)}; ${this.describe({
        persistedVersion: persisted?.version,
        persistedRecent: persisted?.recentAgentSettings[0],
        pending: missing.map(item => ({
          operation: item.label,
          baseline: item.before?.version,
          expectedCount: item.publication?.count,
          expected: item.publication?.detail,
          seenRevisions: [...item.snapshots.keys()],
          latestSeen: item.latestSeen,
          seenRecents: [...item.snapshots.values()].map(snapshot => snapshot.recentAgentSettings[0]),
          outcome: item.unknown ? 'unknown admission'
            : !item.publication ? 'request still pending'
              : persisted?.version === item.before?.version ? 'advisory write did not advance revision'
                : 'publication not observed',
        })),
      })}`);
    }
  }

  #match(item: PendingPublication): void {
    const { before, publication } = item;
    if (!before || !publication) return;
    const ordered: RemoteSettingsSnapshot[] = [];
    for (let version = before.version + 1; version <= before.version + publication.count; version++) {
      const snapshot = item.snapshots.get(version);
      if (!snapshot) return;
      ordered.push(snapshot);
    }
    if (publication.matches(ordered, before)) this.#finish(item);
  }

  #finish(item: PendingPublication): void {
    this.#pending.delete(item);
    item.done.resolve();
  }
}
