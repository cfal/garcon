import type { StartChatCommandRequest, StartChatCommandResponse } from '../../contract/chat-command-contracts.js';
import { effectiveExecutorId } from '../../contract/executors.js';
import type { RemoteSettingsSnapshot } from '../../contract/settings.js';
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

interface RevisionClaim {
  first: number;
  last: number;
  owner: string;
}

export class StartupPreferencesRevisions {
  readonly #claims = new Set<RevisionClaim>();
  #dispatching = false;

  async dispatch<T>(run: () => Promise<T>): Promise<T> {
    if (this.#dispatching) throw new Error('Concurrent startup preferences writers must be observed as a batch');
    this.#dispatching = true;
    try {
      return await run();
    } finally {
      this.#dispatching = false;
    }
  }

  reserve(first: number, count: number, owner: string): () => void {
    const last = first + count - 1;
    const conflict = [...this.#claims].find(claim => first <= claim.last && claim.first <= last);
    if (conflict) {
      throw new Error(`Startup preferences revisions ${first}..${last} for ${owner} overlap outstanding revisions ${conflict.first}..${conflict.last} for ${conflict.owner}; the later request was not sent`);
    }
    const claim = { first, last, owner };
    this.#claims.add(claim);
    return () => { this.#claims.delete(claim); };
  }
}

const revisionsByTest = new WeakMap<object, Map<string, StartupPreferencesRevisions>>();

export function startupPreferencesRevisions(test: object, controller: string): StartupPreferencesRevisions {
  const controllers = revisionsByTest.get(test) ?? new Map<string, StartupPreferencesRevisions>();
  if (!revisionsByTest.has(test)) revisionsByTest.set(test, controllers);
  let revisions = controllers.get(controller);
  if (!revisions) controllers.set(controller, revisions = new StartupPreferencesRevisions());
  return revisions;
}

interface PendingPublication {
  label: string;
  count: number;
  done: Deferred<void>;
  before?: RemoteSettingsSnapshot;
  publication?: SettingsPublication;
  snapshots: Map<number, RemoteSettingsSnapshot>;
  latestSeen?: number;
  unknown?: true;
  releaseClaim?: () => void;
}

class StartupPreferencesObservationError extends Error {}

export function startupPreferencesFailureMessages(error: unknown): string[] {
  if (error instanceof StartupPreferencesObservationError) return [error.message];
  if (error instanceof AggregateError) return error.errors.flatMap(startupPreferencesFailureMessages);
  return [];
}

export class StartupPreferencesObserver {
  readonly #pending = new Set<PendingPublication>();
  readonly #closed = new Deferred<void>();
  #closing = false;
  #drained: Promise<void> | undefined;

  constructor(
    private readonly generation: number,
    private readonly readSettings: () => Promise<RemoteSettingsSnapshot>,
    private readonly describe: (value: unknown) => string,
    private readonly revisions: StartupPreferencesRevisions,
  ) {}

  async observe<T>(
    label: string,
    count: number,
    send: () => Promise<T>,
    expected: (result: T, before: RemoteSettingsSnapshot) => SettingsPublication | null,
    isRefusal: (error: unknown, before: RemoteSettingsSnapshot) => boolean | Promise<boolean>,
  ): Promise<T> {
    if (this.#closing || this.#closed.settled) throw new Error('Cannot observe startup preferences on a closing socket');
    if (!Number.isSafeInteger(count) || count < 1) throw new Error('Expected a positive settings revision count');
    return this.revisions.dispatch(() => this.#observe(label, count, send, expected, isRefusal));
  }

  async #observe<T>(
    label: string,
    count: number,
    send: () => Promise<T>,
    expected: (result: T, before: RemoteSettingsSnapshot) => SettingsPublication | null,
    isRefusal: (error: unknown, before: RemoteSettingsSnapshot) => boolean | Promise<boolean>,
  ): Promise<T> {
    const item: PendingPublication = { label, count, done: new Deferred<void>(), snapshots: new Map() };
    this.#pending.add(item);
    try {
      item.before = await this.readSettings();
      if (this.#closed.settled) throw new Error('Socket closed before interactive start dispatch');
      item.releaseClaim = this.revisions.reserve(item.before.version + 1, count, `socket generation ${this.generation}, ${label}`);
      let result: T;
      try {
        result = await send();
      } catch (error) {
        item.unknown = true;
        if (await isRefusal(error, item.before)) item.unknown = undefined;
        throw error;
      }
      item.publication = expected(result, item.before) ?? undefined;
      if (item.publication) {
        if (item.publication.count !== count) throw new Error('Observed settings count differs from its reservation');
        this.#match(item);
      }
      return result;
    } finally {
      if (!item.publication && !item.unknown) this.#finish(item);
    }
  }

  receive(snapshot: RemoteSettingsSnapshot): void {
    for (const item of this.#pending) {
      if (!item.before || snapshot.version <= item.before.version) continue;
      item.latestSeen = Math.max(item.latestSeen ?? 0, snapshot.version);
      if (snapshot.version > item.before.version + item.count) continue;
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
    // Captures socket evidence at the decision, before promise continuations or diagnostic IO.
    const failureAt = (message: string) => {
      const missing = pending.filter(item => !item.done.settled).map(item => ({
        operation: item.label,
        baseline: item.before?.version,
        expectedCount: item.count,
        expected: item.publication?.detail,
        seenRevisions: [...item.snapshots.keys()],
        latestSeen: item.latestSeen,
        seenRecents: [...item.snapshots.values()].map(snapshot => snapshot.recentAgentSettings[0]),
        unknown: item.unknown,
        requestPending: !item.publication,
      }));
      if (missing.length) return { message, missing };
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    const failure = await Promise.race([
      Promise.all(pending.map(item => item.done.promise)).then(() => undefined),
      this.#closed.promise.then(() => failureAt('socket closed before publication')),
      new Promise<ReturnType<typeof failureAt>>(resolve => {
        timer = setTimeout(() => resolve(failureAt('timed out before publication')), timeoutMs);
      }),
    ]).finally(() => clearTimeout(timer));
    if (!failure) return;

    const persisted = await withTimeout(this.readSettings(), 2_000, () => 'settings diagnostic timed out').catch(() => null);
    throw new StartupPreferencesObservationError(`Startup preferences on socket generation ${this.generation}: ${failure.message}; ${this.describe({
      persistedVersion: persisted?.version,
      persistedRecent: persisted?.recentAgentSettings[0],
      pending: failure.missing.map(({ unknown, requestPending, ...item }) => ({
        ...item,
        outcome: unknown ? 'unknown admission'
          : requestPending ? 'request still pending'
            : persisted?.version === item.baseline ? 'advisory write did not advance revision'
              : 'publication not observed',
      })),
    })}`);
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
    item.releaseClaim?.();
    item.done.resolve();
  }
}
