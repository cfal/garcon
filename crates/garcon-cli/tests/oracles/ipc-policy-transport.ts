type Role = 'controller' | 'executor';
type ByteHeaders = [string, number[]][];
type FixtureEvent =
  | { kind: 'ready'; role: Role; generation: string }
  | { kind: 'connected' }
  | { kind: 'cancelled'; id: number }
  | { kind: 'request'; id: number; method: string; target: string; headers: ByteHeaders; body: number[] };

export type PolicyWireRequest = Readonly<{ method: string; target: string; body: readonly number[] }>;
type PolicyReply = { response: Response; truncated?: boolean } | { close: true };

export async function startPolicyIpc(
  harness: string,
  root: string,
  role: Role,
  handle: (request: Request, role: Role, generation: string, wire: PolicyWireRequest) => Promise<PolicyReply>,
  { occupyPipe = false } = {},
) {
  const child = Bun.spawn([harness, occupyPipe ? 'ipc-busy-fixture' : 'ipc-fixture', root, role], {
    stdin: 'pipe', stdout: 'pipe', stderr: 'inherit',
  });
  const ready = Promise.withResolvers<string>();
  let generation: string | undefined;
  let failure: unknown;
  const counts = { streams: 0, contexts: 0, applications: 0 };
  const active = new Map<number, { request: Promise<void>; stop: AbortController }>();
  const send = async (event: Extract<FixtureEvent, { kind: 'request' }>, signal: AbortSignal) => {
    if (!generation) throw new Error('IPC fixture dispatched before readiness');
    const headers = new Headers(event.headers.map(([name, value]) => [name, String.fromCharCode(...value)]));
    const request = new Request(`http://localhost${event.target}`, {
      method: event.method,
      headers,
      body: event.body.length ? new Uint8Array(event.body) : undefined,
      signal,
    });
    const { method, target, body: requestBytes } = event;
    const reply = await handle(request, role, generation, { method, target, body: requestBytes });
    if (signal.aborted) return;
    if ('close' in reply) {
      child.stdin.write(JSON.stringify({ id: event.id, status: 200, headers: [], body: [], close: true }) + '\n');
      child.stdin.flush();
      return;
    }
    const { response, truncated } = reply;
    const rawHeaders: ByteHeaders = [...response.headers].map(([name, value]) =>
      [name, Array.from(value, char => char.charCodeAt(0))]);
    const body = [...new Uint8Array(await response.arrayBuffer())];
    if (signal.aborted) return;
    child.stdin.write(JSON.stringify({ id: event.id, status: response.status, headers: rawHeaders, body, truncated }) + '\n');
    child.stdin.flush();
  };
  const read = async () => {
    const decoder = new TextDecoder();
    let pending = '';
    for await (const bytes of child.stdout) {
      pending += decoder.decode(bytes, { stream: true });
      for (let end = pending.indexOf('\n'); end >= 0; end = pending.indexOf('\n')) {
        const event: FixtureEvent = JSON.parse(pending.slice(0, end));
        pending = pending.slice(end + 1);
        if (event.kind === 'ready') {
          if (generation || event.role !== role) throw new Error('Unexpected IPC fixture readiness');
          generation = event.generation;
          ready.resolve(generation);
        } else if (event.kind === 'connected') {
          counts.streams++;
        } else if (event.kind === 'cancelled') {
          active.get(event.id)?.stop.abort();
        } else {
          if (event.target === '/api/v1/cli/context') counts.contexts++;
          else counts.applications++;
          const stop = new AbortController();
          const request = send(event, stop.signal);
          active.set(event.id, { request, stop });
          void request.then(() => active.delete(event.id), error => {
            active.delete(event.id);
            if (stop.signal.aborted) return;
            failure ??= error;
            ready.reject(error);
            child.stdin.end();
          });
        }
      }
    }
    if (pending) throw new Error('Truncated IPC fixture record');
  };
  const reader = read();
  void reader.catch(ready.reject);
  const exited = child.exited.then(status => {
    ready.reject(new Error(`IPC fixture exited before readiness: ${status}`));
    return status;
  });
  const watchdog = setTimeout(() => ready.reject(new Error('IPC fixture startup hung')), 30_000);
  try {
    await ready.promise;
  } catch (error) {
    child.stdin.end();
    await exited;
    throw error;
  } finally {
    clearTimeout(watchdog);
  }
  let closing: Promise<void> | undefined;
  async function close() {
    try {
      await Promise.all([...active.values()].map(({ request }) => request));
    } finally {
      child.stdin.end();
      const [status] = await Promise.all([exited, reader]);
      if (failure) throw failure;
      if (status !== 0) throw new Error(`IPC fixture failed: ${status}`);
    }
  }
  return { counts, stop: () => closing ??= close() };
}
