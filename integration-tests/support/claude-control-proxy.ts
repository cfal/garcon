import { appendFileSync, existsSync, rmSync } from 'node:fs';
import { completeJsonLines } from './json-lines.js';

export type ClaudeControlRecord =
  | { readonly kind: 'launched'; readonly pid: number; readonly args: readonly string[] }
  | { readonly kind: 'received'; readonly pid: number; readonly frame: Record<string, unknown> }
  | { readonly kind: 'input-ended'; readonly pid: number }
  | { readonly kind: 'signalled'; readonly pid: number; readonly signal: string }
  | { readonly kind: 'exited'; readonly pid: number; readonly code: number }
  | { readonly kind: 'reply-held' | 'reply-released'; readonly pid: number; readonly outcome: unknown; readonly mode: unknown };

export function claudeControlProxyPaths(root: string) {
  return {
    executable: `${root}/claude-control-proxy`,
    log: `${root}/claude-control.jsonl`,
    holdNextReply: `${root}/claude-control-hold`,
    releaseReply: `${root}/claude-control-release`,
  };
}

export async function readClaudeControlLog(path: string): Promise<ClaudeControlRecord[]> {
  const file = Bun.file(path);
  return await file.exists() ? completeJsonLines<ClaudeControlRecord>(await file.text()) : [];
}

if (import.meta.main) await runProxy();

async function runProxy(): Promise<void> {
  const paths = claudeControlProxyPaths(requiredEnvironment('GARCON_CLAUDE_CONTROL_ROOT'));
  const args = process.argv.slice(2);
  const child = Bun.spawn([requiredEnvironment('GARCON_CLAUDE_CONTROL_BINARY'), ...args], {
    env: process.env, stdin: 'pipe', stdout: 'pipe', stderr: 'inherit',
  });
  const record = (entry: ClaudeControlRecord) => appendFileSync(paths.log, `${JSON.stringify(entry)}\n`);
  for (const signal of ['SIGINT', 'SIGTERM'] as const) process.on(signal, () => {
    record({ kind: 'signalled', pid: process.pid, signal });
    child.kill(signal);
  });
  record({ kind: 'launched', pid: process.pid, args });

  let held: { readonly requestId: unknown; reply: { readonly line: string; readonly outcome: unknown; readonly mode: unknown } | null } | null = null;
  let released = false;
  const releaseReply = () => {
    if (!held?.reply || !released) return;
    const { line, outcome, mode } = held.reply;
    process.stdout.write(`${line}\n`);
    record({ kind: 'reply-released', pid: process.pid, outcome, mode });
    held = null;
  };
  const releasePoll = setInterval(() => {
    if (!held || !existsSync(paths.releaseReply)) return;
    released = true;
    releaseReply();
  }, 10);

  const pumpInput = async () => {
    for await (const line of lines(Bun.stdin.stream())) {
      const frame = parseFrame(line);
      const request = frame && isRecord(frame.request) ? frame.request : null;
      if (frame && (frame.type === 'user' || frame.type === 'control_request')) {
        record({ kind: 'received', pid: process.pid, frame });
      }
      child.stdin.write(`${line}\n`);
      child.stdin.flush();
      if (held) {
        released = true;
        releaseReply();
      } else if (request?.subtype === 'set_permission_mode' && existsSync(paths.holdNextReply)) {
        rmSync(paths.holdNextReply);
        released = false;
        held = { requestId: frame?.request_id, reply: null };
      }
    }
    record({ kind: 'input-ended', pid: process.pid });
    child.stdin.end();
  };
  const pumpOutput = async () => {
    for await (const line of lines(child.stdout)) {
      const frame = parseFrame(line);
      const response = frame && isRecord(frame.response) ? frame.response : null;
      if (held && frame?.type === 'control_response' && response?.request_id === held.requestId) {
        const outcome = response?.subtype;
        const mode = isRecord(response?.response) ? response.response.mode : undefined;
        held.reply = { line, outcome, mode };
        record({ kind: 'reply-held', pid: process.pid, outcome, mode });
        releaseReply();
        continue;
      }
      process.stdout.write(`${line}\n`);
    }
  };
  void pumpInput().catch((error: unknown) => {
    console.error(error);
    child.kill();
  });
  const output = pumpOutput();
  const exitCode = await child.exited;
  record({ kind: 'exited', pid: process.pid, code: exitCode });
  await output;
  clearInterval(releasePoll);
  process.exit(exitCode);
}

function requiredEnvironment(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`Claude control proxy requires ${name}.`);
  return value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseFrame(line: string): Record<string, unknown> | null {
  try {
    const frame: unknown = JSON.parse(line);
    return isRecord(frame) ? frame : null;
  } catch {
    return null;
  }
}

async function* lines(stream: ReadableStream<Uint8Array>): AsyncGenerator<string> {
  const decoder = new TextDecoder();
  let pending = '';
  for await (const chunk of stream) {
    pending += decoder.decode(chunk, { stream: true });
    const complete = pending.split('\n');
    pending = complete.pop() ?? '';
    yield* complete;
  }
  pending += decoder.decode();
  if (pending) yield pending;
}
