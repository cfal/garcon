import { Deferred, withTimeout } from './deferred.js';

export type OwnerEvent = {
  chatId: string;
  requestId: string;
  messageId: string;
  viewId: string;
  incarnation: number;
  slot: number | null;
};

type Observation = { phase: string; event: OwnerEvent | string[] };
type Connection = { input: string };

export function chatOwnerGate() {
  const observations: Observation[] = [];
  const held = new Map<string, Deferred<(directive?: string) => void>>();
  const active = new Set<(directive?: string) => void>();
  const listeners = new Set<(observation: Observation) => void>();
  const key = (phase: string, request: string) => JSON.stringify([phase, request]);
  const server = Bun.listen<Connection>({
    hostname: '127.0.0.1',
    port: 0,
    socket: {
      open(socket) {
        socket.data = { input: '' };
      },
      data(socket, data) {
        socket.data.input += Buffer.from(data).toString();
        if (!socket.data.input.includes('\n')) return;
        const [phase, event] = JSON.parse(socket.data.input) as [string, Observation['event']];
        const observation = { phase, event };
        observations.push(observation);
        let released = false;
        const release = (directive = '.') => {
          if (released) return;
          released = true;
          active.delete(release);
          socket.end(directive);
        };
        const eventKey = key(phase, Array.isArray(event) ? event.join(',') : event.requestId);
        const paused = held.get(eventKey);
        if (paused) {
          held.delete(eventKey);
          active.add(release);
          paused.resolve(release);
        } else {
          release();
        }
        for (const listener of listeners) listener(observation);
      },
    },
  });
  function releaseAll() {
    held.clear();
    for (const release of active) release();
  }
  return {
    environment: { GARCON_RS_TEST_ROW_OWNER: `127.0.0.1:${server.port}` },
    observations,
    releaseAll,
    close() {
      releaseAll();
      server.stop(true);
    },
    hold(phase: string, request: string) {
      const reached = new Deferred<(directive?: string) => void>();
      held.set(key(phase, request), reached);
      return () => withTimeout(reached.promise, 25_000, () => `Timed out waiting for row owner ${phase}: ${request}`);
    },
    async waitFor(phase: string, description: string, match: (event: Observation['event']) => boolean, afterIndex = 0) {
      const matches = (observation: Observation) => observation.phase === phase && match(observation.event);
      const existing = observations.slice(afterIndex).find(matches);
      if (existing) return existing.event;
      const reached = new Deferred<Observation['event']>();
      const listener = (observation: Observation) => {
        if (matches(observation)) reached.resolve(observation.event);
      };
      listeners.add(listener);
      try {
        return await withTimeout(reached.promise, 25_000, () => `Timed out waiting for row owner ${phase}: ${description}`);
      } finally {
        listeners.delete(listener);
      }
    },
  };
}
