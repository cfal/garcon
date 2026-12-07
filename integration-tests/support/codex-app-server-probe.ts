import { isRecord } from '../../contract/json.js';
import { BoundedLog } from './bounded-log.js';
import { withTimeout } from './deferred.js';
import { pumpLines } from './garcon-process.js';
import { CODEX_BINARY } from './pinned-agent-binaries.js';

interface Page<T> {
  data: T[];
  nextCursor: string | null;
}

interface PageParams {
  threadId: string;
  cursor?: string | null;
  limit?: number;
  sortDirection: 'asc' | 'desc';
}

interface ThreadTurn {
  id: string;
  status: string;
  itemsView: string;
  items: unknown[];
  error?: unknown;
}

type Child = Bun.Subprocess<'pipe', 'pipe', 'pipe'>;

interface ProbeOptions {
  command?: string;
  env?: Record<string, string>;
  spawn?: (command: string, args: string[], options: { env: typeof process.env }) => Child;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
}

export class CodexAppServerRpcError extends Error {
  constructor(readonly code: number, message: string, readonly data?: unknown) {
    super(message);
    this.name = 'CodexAppServerRpcError';
  }
}

export class CodexAppServerProbe {
  readonly #pending = new Map<number, PendingRequest>();
  readonly #stderr = new BoundedLog<string>(20);
  #nextId = 0;
  #child?: Child;
  #ready?: Promise<{ codexHome: string }>;
  #output: Promise<unknown>[] = [];
  #closed = false;

  constructor(private readonly options: ProbeOptions = {}) {}

  connect(): Promise<{ codexHome: string }> {
    if (this.#closed) return Promise.reject(new Error('Codex probe is closed'));
    return this.#ready ??= this.#initialize();
  }

  async request<T>(method: string, params: unknown, timeoutMs = 15_000): Promise<T> {
    await this.connect();
    return this.#sendRequest<T>(method, params, timeoutMs);
  }

  resumeThread(params: ReturnType<typeof buildThreadResumeParams>) {
    return this.request<{ thread: { id: string; path: string } }>('thread/resume', params);
  }

  listThreadTurns(params: PageParams & { itemsView: 'notLoaded' }) {
    return this.request<Page<ThreadTurn>>('thread/turns/list', params);
  }

  listThreadItems(params: PageParams) {
    return this.request<Page<{ turnId: string; item: { id: string } }>>('thread/items/list', params);
  }

  async #initialize(): Promise<{ codexHome: string }> {
    const command = this.options.command ?? CODEX_BINARY;
    const args = ['app-server', '--listen', 'stdio://'];
    const env = this.options.env ?? process.env;
    const child = this.#child = this.options.spawn
      ? this.options.spawn(command, args, { env })
      : Bun.spawn([command, ...args], { env, stdin: 'pipe', stdout: 'pipe', stderr: 'pipe' });
    this.#output = [
      pumpLines(child.stdout, 'stdout', () => {}, line => this.#receive(line.slice('[stdout] '.length))),
      pumpLines(child.stderr, 'stderr', () => {}, line => this.#stderr.push(line)),
      child.exited.then(code => this.#fail(new Error(`Codex app-server exited (${code}): ${this.#stderr.values().join('\n')}`))),
    ].map(task => task.catch(error => this.#fail(error instanceof Error ? error : new Error(String(error)))));
    const initialized = await this.#sendRequest<{ codexHome: string }>('initialize', {
      clientInfo: { name: 'garcon-test', title: 'Garcon integration probe', version: '0.0.0' },
      capabilities: { experimentalApi: true, requestAttestation: false },
    }, 15_000);
    this.#write({ method: 'initialized' });
    return initialized;
  }

  #write(frame: object): void {
    if (this.#closed || !this.#child) throw new Error('Codex probe is not connected');
    this.#child.stdin.write(`${JSON.stringify(frame)}\n`);
    void this.#child.stdin.flush();
  }

  async #sendRequest<T>(method: string, params: unknown, timeoutMs: number): Promise<T> {
    const id = ++this.#nextId;
    const pending = Promise.withResolvers<unknown>();
    this.#pending.set(id, pending);
    try {
      this.#write({ id, method, params });
      return await withTimeout(pending.promise, timeoutMs,
        () => `Codex ${method} timed out: ${this.#stderr.values().join('\n')}`) as T;
    } finally {
      this.#pending.delete(id);
    }
  }

  #receive(line: string): void {
    if (!line.trim()) return;
    const frame: unknown = JSON.parse(line);
    if (!isRecord(frame)) throw new Error('Invalid Codex app-server frame');
    if (typeof frame.method === 'string') {
      if (typeof frame.id === 'number' || typeof frame.id === 'string') {
        this.#write({ id: frame.id, error: { code: -32601, message: 'Unexpected server request in read-only probe' } });
      }
      return;
    }
    if (typeof frame.id !== 'number') return;
    const pending = this.#pending.get(frame.id);
    if (!pending) return;
    if ('result' in frame) pending.resolve(frame.result);
    else if (isRecord(frame.error) && typeof frame.error.code === 'number' && typeof frame.error.message === 'string') {
      pending.reject(new CodexAppServerRpcError(frame.error.code, frame.error.message, frame.error.data));
    } else pending.reject(new Error('Invalid Codex app-server reply'));
  }

  #fail(error: Error): void {
    for (const pending of this.#pending.values()) pending.reject(error);
  }

  async shutdown(): Promise<void> {
    this.#closed = true;
    const child = this.#child;
    if (!child) return;
    if (child.exitCode === null) {
      void child.stdin.end();
      try {
        await withTimeout(child.exited, 2_000, () => 'Codex probe did not stop');
      } catch {
        child.kill('SIGKILL');
        await child.exited;
      }
    }
    await Promise.all(this.#output);
  }
}

export function buildThreadResumeParams(input: {
  agentSessionId: string;
  nativePath: string;
  model: string;
  projectPath: string;
}) {
  return {
    threadId: input.agentSessionId, path: input.nativePath, model: input.model, cwd: input.projectPath,
    excludeTurns: true, serviceTier: 'default', sandbox: 'workspace-write', approvalPolicy: 'never',
    approvalsReviewer: 'user',
  };
}

function speed(tier: unknown): string {
  if (tier === 'priority' || tier === 'fast') return 'fast';
  if (tier == null || tier === 'default') return 'standard';
  return tier === 'flex' || tier === 'ultrafast' ? tier : 'unknown';
}

// The pinned app-server records billed responses separately from context counters.
export function rolloutSpeeds(rollout: string): string[] {
  const speeds: string[] = [];
  const turns = new Map<string, string | null>();
  let currentSpeed: string | null = null;
  let activeTurn: string | undefined;
  let fileThread: string | undefined;
  for (const line of rollout.split('\n')) {
    if (!line) continue;
    const entry: unknown = JSON.parse(line);
    if (!isRecord(entry) || !isRecord(entry.payload)) continue;
    const { payload } = entry;
    const turn = typeof payload.turn_id === 'string' ? payload.turn_id : undefined;
    if (entry.type === 'session_meta' && fileThread === undefined && typeof payload.id === 'string') fileThread = payload.id;
    if (payload.type === 'thread_settings_applied' && isRecord(payload.thread_settings)) {
      currentSpeed = speed(payload.thread_settings.service_tier);
      if (activeTurn && turns.get(activeTurn) === null) turns.set(activeTurn, currentSpeed);
    }
    if (turn && (entry.type === 'turn_context' || payload.type === 'task_started' || payload.type === 'turn_started')) {
      activeTurn = turn;
      if (!turns.has(turn)) turns.set(turn, currentSpeed);
    }
    if (entry.type !== 'token_usage_record' || !isRecord(payload.usage)) continue;
    if (fileThread && payload.thread_id !== fileThread) continue;
    const { input_tokens, output_tokens } = payload.usage;
    if (typeof input_tokens !== 'number' || typeof output_tokens !== 'number' || input_tokens + output_tokens === 0) continue;
    speeds.push((turn && turns.get(turn)) ?? currentSpeed ?? 'standard');
  }
  return speeds;
}
