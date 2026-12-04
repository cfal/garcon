import { expect, setSystemTime, spyOn, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { TranscriptSearchService } from '../transcript-search-service.js';
import { syntheticRows } from './fixtures.js';

async function waitFor(predicate: () => boolean): Promise<void> {
  const deadline = performance.now() + 5_000;
  while (!predicate()) {
    if (performance.now() >= deadline) throw new Error('computed search status did not arrive');
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
}

function controlStatusTimers() {
  const set = globalThis.setTimeout;
  const clear = globalThis.clearTimeout;
  const pending = new Map<ReturnType<typeof setTimeout>, { due: number; fire(): void }>();
  let now = 0;
  // The real workers and their watchdogs keep using real time.
  const schedule = spyOn(globalThis, 'setTimeout').mockImplementation(new Proxy(set, {
    apply(target, receiver, args) {
      const [callback, delay, ...rest] = args;
      if (delay !== 250 || typeof callback !== 'function') {
        return Reflect.apply(target, receiver, args);
      }
      const timer = set(() => {}, 60_000);
      timer.unref();
      pending.set(timer, { due: now + delay, fire: () => callback(...rest) });
      return timer;
    },
  }));
  const cancel = spyOn(globalThis, 'clearTimeout');
  function discardCancelled() {
    for (const timer of pending.keys()) {
      if (cancel.mock.calls.some(([cleared]) => Object.is(cleared, timer))) pending.delete(timer);
    }
  }
  return {
    get pendingCount() {
      discardCancelled();
      return pending.size;
    },
    advance(ms: number) {
      now += ms;
      discardCancelled();
      for (const [timer, { due, fire }] of pending) {
        if (due > now) continue;
        pending.delete(timer);
        clear(timer);
        fire();
      }
    },
    restore() {
      schedule.mockRestore();
      cancel.mockRestore();
      for (const timer of pending.keys()) clear(timer);
    },
  };
}

async function runPublicationSchedule(schedule: 'long' | 'short') {
  const workspaceDirectory = mkdtempSync(join(tmpdir(), 'search-status-publication-'));
  const service = new TranscriptSearchService({ workspaceDirectory, logger: console });
  const timers = controlStatusTimers();
  const published: ReturnType<typeof service.status>[] = [];
  const unsubscribe = service.onStatusChanged((status) => published.push(status));
  const first = Promise.withResolvers<void>();
  const last = Promise.withResolvers<void>();
  try {
    await service.enable(new AbortController().signal);
    await waitFor(() => service.status().phase === 'degraded');
    published.length = 0;
    service.beginResync(1);
    const entry = service.status();
    expect(entry).toMatchObject({ phase: 'rebuilding', queuedJobs: 0 });
    expect(published).toEqual([entry]);

    // A new scope with the same visible fields recomputes the same status.
    setSystemTime(new Date(Date.parse(entry.updatedAt) + 1_000));
    const scope = service.beginResync(1);
    expect(service.status()).toEqual(entry);
    timers.advance(250);
    expect(published).toEqual([entry]);

    const syncing = service.syncChat({
      mode: 'replace',
      chatId: 'publication-chat',
      transcriptViewId: 'publication-view',
      expectedAfterOrdinal: 0,
      targetThrough: 2,
      source: async function* () {
        await first.promise;
        yield { rows: syntheticRows({ seed: 1, count: 1 }), advanceTo: 1 };
        await last.promise;
        yield { rows: syntheticRows({ seed: 2, count: 1, startOrdinal: 2 }), advanceTo: 2 };
      },
    });
    void syncing.catch(() => {});
    await waitFor(() => service.status().activeChat?.position === 0);
    timers.advance(100);
    first.resolve();
    await waitFor(() => service.status().activeChat?.position === 1);
    expect(published).toEqual([entry]);

    const expected = [entry];
    if (schedule === 'long') {
      const latest = service.status();
      expect(latest).toMatchObject({
        phase: 'rebuilding', chats: { pending: 1 }, queuedJobs: 1, backlogRows: 1,
        activeChat: { position: 1, total: 2 },
      });
      timers.advance(149);
      expect(published).toEqual(expected);
      timers.advance(1);
      expected.push(latest);
      expect(published).toEqual(expected);
      timers.advance(250);
      expect(published).toEqual(expected);
    } else {
      expect(timers.pendingCount).toBe(1);
    }
    last.resolve();
    await syncing;
    scope.chatSettled();
    scope.complete();
    await waitFor(() => service.status().phase === 'ready');
    const ready = service.status();
    expect(ready).toMatchObject({ phase: 'ready', chats: { indexed: 1 }, queuedJobs: 0, resync: null });
    expected.push(ready);
    expect(published).toEqual(expected);
    expect(timers.pendingCount).toBe(0);
    timers.advance(500);
    expect(published).toEqual(expected);
  } finally {
    first.resolve();
    last.resolve();
    unsubscribe();
    try {
      await service.close();
    } finally {
      timers.restore();
      setSystemTime();
      rmSync(workspaceDirectory, { recursive: true, force: true });
    }
  }
}

test('status publication samples latest progress at the first deadline', () => runPublicationSchedule('long'), 15_000);
test('status publication sends ready before the pending progress sample', () => runPublicationSchedule('short'), 15_000);
