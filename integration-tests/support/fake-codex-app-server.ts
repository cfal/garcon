#!/usr/bin/env bun

import { randomUUID } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { dirname, join } from 'node:path';
import { createCodexRolloutFileName, parseCodexRolloutFileName } from './codex-rollout-filename.js';

export {};

const decoder = new TextDecoder();
const startedThreads = new Map<string, string>();
const routingControlDirectory = process.env.INTEGRATION_CODEX_ROUTING_CONTROL_DIR;
const answeredApprovalControls = new Map<number, string>();
const emittedApprovalControls = new Set<string>();
const emittedMessageControls = new Set<string>();
let processRole: 'started' | 'resumed' | null = null;
let processThreadId: string | null = null;
let processTurnId: string | null = null;
let interruptedTurnId: string | null = null;
let buffered = '';
const codexHome = resolveFakeCodexHome();

const routingControlPoll = routingControlDirectory
  ? setInterval(() => {
      publishControlledApprovals();
      publishControlledMessages();
    }, 10)
  : null;
routingControlPoll?.unref();

for await (const chunk of Bun.stdin.stream()) {
  buffered += decoder.decode(chunk, { stream: true });
  let newline = buffered.indexOf('\n');
  while (newline >= 0) {
    respond(buffered.slice(0, newline));
    buffered = buffered.slice(newline + 1);
    newline = buffered.indexOf('\n');
  }
}
if (buffered.trim()) respond(buffered);

function respond(line: string): void {
  if (!line.trim()) return;
  const request = JSON.parse(line) as {
    id?: number;
    method?: string;
    params?: Record<string, unknown>;
    result?: unknown;
    error?: unknown;
  };
  if (typeof request.id !== 'number') return;
  if (!request.method && ('result' in request || 'error' in request)) {
    recordApprovalResponse(request.id, request.result, request.error);
    return;
  }
  if (request.method === 'initialize') {
    write(request.id, {
      userAgent: 'garcon/0.180.0 (synthetic)',
      codexHome,
      platformFamily: 'unix',
      platformOs: 'linux',
    });
    return;
  }
  if (request.method === 'thread/start') {
    startThread(request.id, request.params);
    return;
  }
  if (request.method === 'thread/resume') {
    resumeThread(request.id, request.params);
    return;
  }
  if (request.method === 'thread/unsubscribe') {
    write(request.id, {});
    return;
  }
  if (request.method === 'turn/start') {
    startTurn(request.id, request.params);
    return;
  }
  if (request.method === 'turn/interrupt' && routingControlDirectory) {
    write(request.id, {});
    if (processThreadId && processTurnId) {
      interruptedTurnId = processTurnId;
      notify('turn/completed', {
        threadId: processThreadId,
        turn: codexTurn(processTurnId, 'interrupted', new Date().toISOString()),
      });
    }
    return;
  }
  if (request.method === 'thread/list') {
    const callLog = process.env.INTEGRATION_CODEX_CALL_LOG;
    if (callLog) appendFileSync(callLog, 'thread/list\n');
    const discoveryMode = codexDiscoveryMode();
    if (discoveryMode === 'error') {
      writeError(
        request.id,
        -32001,
        'Codex discovery failed at /home/private/.codex/sessions/rollout-secret.jsonl',
      );
      return;
    }
    if (discoveryMode === 'miss') {
      write(request.id, { data: [], nextCursor: null, backwardsCursor: null });
      return;
    }
    const threadId = process.env.INTEGRATION_CODEX_THREAD_ID;
    const nativePath = process.env.INTEGRATION_CODEX_NATIVE_PATH;
    const discovered = discoverCodexThreads();
    const explicit = threadId && nativePath ? [{ id: threadId, path: nativePath }] : [];
    write(request.id, {
      data: [
        ...explicit,
        ...discovered.filter(
          (thread) =>
            !explicit.some(
              (candidate) => candidate.id === thread.id || candidate.path === thread.path,
            ),
        ),
      ],
      nextCursor: null,
      backwardsCursor: null,
    });
    return;
  }
  if (request.method === 'thread/loaded/list') {
    write(request.id, { data: [] });
    return;
  }
  if (request.method === 'thread/turns/list') {
    const history = process.env.INTEGRATION_CODEX_HISTORY_FIXTURE === '1'
      ? fixturePaginatedHistory()
      : paginatedHistoryForThread(request.params);
    write(request.id, {
      data: history.turns,
      nextCursor: null,
      backwardsCursor: null,
    });
    return;
  }
  if (request.method === 'thread/items/list') {
    const history = process.env.INTEGRATION_CODEX_HISTORY_FIXTURE === '1'
      ? fixturePaginatedHistory()
      : paginatedHistoryForThread(request.params);
    write(request.id, { data: history.items, nextCursor: null, backwardsCursor: null });
    return;
  }
  if (request.method === 'thread/fork') {
    const callLog = process.env.INTEGRATION_CODEX_CALL_LOG;
    if (callLog) appendFileSync(callLog, 'thread/fork\n');
    const paramsLog = process.env.INTEGRATION_CODEX_FORK_PARAMS_LOG;
    if (paramsLog) appendFileSync(paramsLog, `${JSON.stringify(request.params ?? {})}\n`);
    if (process.env.INTEGRATION_CODEX_FORK_JSONL === '1') {
      forkJsonlThread(request.id, request.params);
      return;
    }
    process.stdout.write(`${JSON.stringify({
      id: request.id,
      error: { code: -32601, message: 'paginated_threads is not supported yet' },
    })}\n`);
    return;
  }
  process.stdout.write(`${JSON.stringify({
    id: request.id,
    error: { code: -32601, message: `Unsupported integration fixture method ${request.method}` },
  })}\n`);
}

function startThread(id: number, params: Record<string, unknown> | undefined): void {
  const now = new Date();
  const threadId = randomUUID();
  const modelProvider = selectedModelProvider(params);
  const nativeDirectory = join(
    codexHome,
    'sessions',
    String(now.getUTCFullYear()),
    String(now.getUTCMonth() + 1).padStart(2, '0'),
    String(now.getUTCDate()).padStart(2, '0'),
  );
  const nativePath = join(nativeDirectory, createCodexRolloutFileName(threadId, now));
  const timestamp = now.toISOString();
  const cwd = typeof params?.cwd === 'string' ? params.cwd : '/';
  mkdirSync(nativeDirectory, { recursive: true, mode: 0o700 });
  writeFileSync(
    nativePath,
    `${JSON.stringify({
      timestamp,
      type: 'session_meta',
      payload: {
        id: threadId,
        timestamp,
        cwd,
        originator: 'garcon-integration',
        cli_version: '0.144.6',
        source: 'vscode',
        model_provider: modelProvider,
        history_mode: params?.historyMode === 'paginated' ? 'paginated' : 'legacy',
        ...(params?.historyMode === 'paginated' ? { history_base: null } : {}),
      },
    })}\n`,
    { mode: 0o600 },
  );
  startedThreads.set(threadId, nativePath);
  processRole = 'started';
  processThreadId = threadId;
  recordThreadStart(threadId, modelProvider);
  write(id, {
    thread: { id: threadId, path: nativePath },
    model: typeof params?.model === 'string' ? params.model : 'gpt',
    modelProvider,
    serviceTier: null,
    cwd,
  });
}

function resumeThread(id: number, params: Record<string, unknown> | undefined): void {
  const threadId = typeof params?.threadId === 'string' ? params.threadId : null;
  const nativePath = typeof params?.path === 'string' ? params.path : null;
  if (!threadId || !nativePath) {
    writeError(id, -32602, 'thread not found without a rollout path');
    return;
  }
  startedThreads.set(threadId, nativePath);
  processRole = 'resumed';
  processThreadId = threadId;
  write(id, {
    thread: { id: threadId, path: nativePath },
    model: typeof params?.model === 'string' ? params.model : 'gpt',
    modelProvider: 'openai',
    serviceTier: null,
    cwd: typeof params?.cwd === 'string' ? params.cwd : '/',
  });
}

function startTurn(id: number, params: Record<string, unknown> | undefined): void {
  const threadId = typeof params?.threadId === 'string' ? params.threadId : null;
  const nativePath = threadId ? startedThreads.get(threadId) : null;
  if (!threadId || !nativePath) {
    writeError(id, -32602, 'thread not found');
    return;
  }

  const input = Array.isArray(params?.input) ? params.input : [];
  const providerInput = input
    .filter((item): item is { type: string; text: string } => (
      Boolean(item)
      && typeof item === 'object'
      && (item as { type?: unknown }).type === 'text'
      && typeof (item as { text?: unknown }).text === 'string'
    ))
    .map((item) => item.text)
    .join('\n');
  const carriedContextEnd = providerInput.lastIndexOf('</carried-context>');
  const userContent = carriedContextEnd >= 0
    ? providerInput.slice(carriedContextEnd + '</carried-context>'.length).trim()
    : providerInput;
  const assistantContent = `codex-answer-${userContent}`;
  if (process.env.INTEGRATION_CODEX_STREAMING_TURN === '1') {
    startStreamingTurn(id, threadId, nativePath, userContent);
    return;
  }
  const timestamp = new Date().toISOString();
  appendFileSync(
    nativePath,
    [
      JSON.stringify({
        timestamp,
        type: 'response_item',
        payload: {
          type: 'message',
          role: 'user',
          content: [{ type: 'input_text', text: userContent }],
        },
      }),
      JSON.stringify({
        timestamp,
        type: 'event_msg',
        payload: { type: 'user_message', message: userContent },
      }),
      JSON.stringify({
        timestamp,
        type: 'response_item',
        payload: {
          type: 'message',
          role: 'assistant',
          content: [{ type: 'output_text', text: assistantContent }],
        },
      }),
      '',
    ].join('\n'),
  );

  const turnId = randomUUID();
  processTurnId = turnId;
  write(id, {
    turn: codexTurn(turnId, 'inProgress', timestamp),
  });
  notify('turn/started', {
    threadId,
    turn: codexTurn(turnId, 'inProgress', timestamp),
  });
  notify('turn/completed', {
    threadId,
    turn: codexTurn(turnId, 'completed', timestamp),
  });
}

function streamedLiveAnswers(userContent: string): readonly string[] {
  return [`codex-live-${userContent}`, `codex-live2-${userContent}`];
}

function startStreamingTurn(
  id: number,
  threadId: string,
  nativePath: string,
  userContent: string,
): void {
  const timestamp = new Date().toISOString();
  const turnId = randomUUID();
  processTurnId = turnId;
  const metadata = { turn_id: turnId };
  const reasoningItemId = `${turnId}-reasoning`;
  appendFileSync(
    nativePath,
    [
      JSON.stringify({
        timestamp,
        type: 'response_item',
        payload: {
          type: 'message',
          id: `${turnId}-user`,
          role: 'user',
          content: [{ type: 'input_text', text: userContent }],
          internal_chat_message_metadata_passthrough: metadata,
        },
      }),
      JSON.stringify({
        timestamp,
        type: 'event_msg',
        payload: { type: 'user_message', message: userContent },
      }),
      JSON.stringify({
        timestamp,
        type: 'response_item',
        payload: {
          type: 'reasoning',
          id: reasoningItemId,
          summary: [{ type: 'summary_text', text: `codex-reasoning-${userContent}` }],
          internal_chat_message_metadata_passthrough: metadata,
        },
      }),
      '',
    ].join('\n'),
  );

  write(id, { turn: codexTurn(turnId, 'inProgress', timestamp) });
  notify('turn/started', { threadId, turn: codexTurn(turnId, 'inProgress', timestamp) });
  notify('item/completed', {
    threadId,
    turnId,
    item: {
      type: 'reasoning',
      id: reasoningItemId,
      summary: [`codex-reasoning-${userContent}`],
      content: [],
    },
  });
  streamedLiveAnswers(userContent).forEach((text, index) => {
    notify('item/completed', {
      threadId,
      turnId,
      item: {
        type: 'agentMessage',
        id: `${turnId}-live-${index}`,
        text,
        phase: null,
        memoryCitation: null,
      },
    });
  });

  awaitTurnRelease(() => {
    const completedAt = new Date().toISOString();
    appendFileSync(
      nativePath,
      `${streamedLiveAnswers(userContent).map((text, index) => JSON.stringify({
        timestamp: completedAt,
        type: 'response_item',
        payload: {
          type: 'message',
          id: `${turnId}-live-${index}`,
          role: 'assistant',
          content: [{ type: 'output_text', text }],
          internal_chat_message_metadata_passthrough: metadata,
        },
      })).join('\n')}\n`,
    );
    notify('turn/completed', { threadId, turn: codexTurn(turnId, 'completed', completedAt) });
  });
}

function awaitTurnRelease(finish: () => void): void {
  const releasePath = process.env.INTEGRATION_CODEX_TURN_RELEASE;
  if (!releasePath) {
    finish();
    return;
  }
  const poll = setInterval(() => {
    if (!existsSync(releasePath)) return;
    clearInterval(poll);
    finish();
  }, 1_000);
}

function forkJsonlThread(id: number, params: Record<string, unknown> | undefined): void {
  const threadId = typeof params?.threadId === 'string' ? params.threadId : null;
  const sourcePath = typeof params?.path === 'string' ? params.path : null;
  if (!threadId || !sourcePath) {
    process.stdout.write(`${JSON.stringify({
      id,
      error: {
        code: -32600,
        message: `no rollout found for thread id ${threadId ?? 'unknown'}`,
      },
    })}\n`);
    return;
  }

  try {
    const targetThreadId = randomUUID();
    const targetPath = join(
      dirname(sourcePath),
      createCodexRolloutFileName(targetThreadId, new Date()),
    );
    const lines = readFileSync(sourcePath, 'utf8').split('\n');
    const metadataIndex = lines.findIndex((entry) => entry.trim());
    const metadata = JSON.parse(lines[metadataIndex]!) as {
      type?: unknown;
      payload?: Record<string, unknown>;
    };
    if (metadata.type !== 'session_meta' || !metadata.payload) {
      throw new Error('source transcript has no session metadata');
    }
    lines[metadataIndex] = JSON.stringify({
      ...metadata,
      payload: { ...metadata.payload, id: targetThreadId },
    });
    const lastTurnId = typeof params?.lastTurnId === 'string' ? params.lastTurnId : null;
    let targetContent: string | null;
    if (lastTurnId) {
      const cutoff = forkCutoffThroughTurn(lines, lastTurnId);
      targetContent = cutoff === null ? null : `${lines.slice(0, cutoff).join('\n')}\n`;
    } else {
      targetContent = lines.join('\n');
    }
    if (targetContent === null) {
      process.stdout.write(`${JSON.stringify({
        id,
        error: { code: -32600, message: `turn not found: ${lastTurnId}` },
      })}\n`);
      return;
    }
    writeFileSync(targetPath, targetContent);
    write(id, {
      thread: { id: targetThreadId, path: targetPath },
      model: typeof params?.model === 'string' ? params.model : 'gpt',
      modelProvider: 'openai',
      serviceTier: null,
      cwd: typeof params?.cwd === 'string' ? params.cwd : '/',
    });
  } catch (error) {
    process.stdout.write(`${JSON.stringify({
      id,
      error: {
        code: -32602,
        message: error instanceof Error ? error.message : String(error),
      },
    })}\n`);
  }
}

function forkCutoffThroughTurn(lines: string[], lastTurnId: string): number | null {
  let currentTurnId: string | null = null;
  let cutoff: number | null = null;
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]!;
    if (!line.trim()) continue;
    let entry: Record<string, unknown>;
    try {
      entry = JSON.parse(line) as Record<string, unknown>;
    } catch {
      continue;
    }
    const payload = recordValue(entry.payload);
    if (entry.type === 'response_item' && payload?.type === 'message' && payload.role === 'user') {
      const nextTurnId = responseItemTurnId(payload) ?? `turn-${index}`;
      if (currentTurnId === lastTurnId && nextTurnId !== lastTurnId) return cutoff;
      currentTurnId = nextTurnId;
    } else if (!currentTurnId && entry.type !== 'session_meta') {
      currentTurnId = `turn-${index}`;
    }
    if (currentTurnId === lastTurnId) cutoff = index + 1;
  }
  return currentTurnId === lastTurnId ? cutoff : null;
}

function write(id: number, result: unknown): void {
  process.stdout.write(`${JSON.stringify({ id, result })}\n`);
}

function writeError(id: number, code: number, message: string): void {
  process.stdout.write(`${JSON.stringify({ id, error: { code, message } })}\n`);
}

function notify(method: string, params: unknown): void {
  process.stdout.write(`${JSON.stringify({ method, params })}\n`);
}

function codexTurn(
  id: string,
  status: 'inProgress' | 'completed' | 'interrupted',
  timestamp: string,
): Record<string, unknown> {
  const startedAt = Date.parse(timestamp);
  return {
    id,
    items: [],
    itemsView: 'full',
    status,
    error: null,
    startedAt,
    completedAt: status === 'inProgress' ? null : startedAt,
    durationMs: status === 'inProgress' ? null : 0,
  };
}

function fixturePaginatedHistory(): {
  turns: Record<string, unknown>[];
  items: Array<{ turnId: string; item: Record<string, unknown> }>;
} {
  return {
    turns: [{
      id: 'turn-1',
      items: [],
      itemsView: 'notLoaded',
      status: 'completed',
      error: null,
      startedAt: 1_753_056_000,
      completedAt: 1_753_056_001,
      durationMs: 1_000,
    }],
    items: [
      {
        turnId: 'turn-1',
        item: {
          type: 'userMessage',
          id: 'user-1',
          content: [{ type: 'text', text: 'paginated prompt' }],
        },
      },
      {
        turnId: 'turn-1',
        item: {
          type: 'agentMessage',
          id: 'assistant-1',
          text: 'paginated answer',
          phase: null,
          memoryCitation: null,
        },
      },
    ],
  };
}

function paginatedHistoryForThread(params: Record<string, unknown> | undefined): {
  turns: Record<string, unknown>[];
  items: Array<{ turnId: string; item: Record<string, unknown> }>;
} {
  const threadId = typeof params?.threadId === 'string' ? params.threadId : null;
  const nativePath = threadId ? nativePathForThread(threadId) : null;
  if (!nativePath) return { turns: [], items: [] };

  const entries = readFileSync(nativePath, 'utf8')
    .split('\n')
    .flatMap((line, lineIndex) => {
      if (!line.trim()) return [];
      try {
        const entry = JSON.parse(line) as Record<string, unknown>;
        return [{ entry, lineIndex }];
      } catch {
        return [];
      }
    });
  const outputs = new Map<string, unknown>();
  for (const { entry } of entries) {
    const payload = recordValue(entry.payload);
    if (entry.type === 'response_item' && payload?.type === 'function_call_output') {
      const callId = stringValue(payload.call_id);
      if (callId) outputs.set(callId, payload.output);
    }
  }

  const turns = new Map<string, { startedAt: number; completedAt: number }>();
  const items: Array<{ turnId: string; item: Record<string, unknown> }> = [];
  let currentTurnId: string | null = null;
  for (const { entry, lineIndex } of entries) {
    const payload = recordValue(entry.payload);
    const timestamp = Date.parse(stringValue(entry.timestamp) ?? '') || Date.now();
    if (entry.type === 'response_item' && payload?.type === 'message' && payload.role === 'user') {
      currentTurnId = responseItemTurnId(payload) ?? `turn-${lineIndex}`;
    }
    if (!currentTurnId && entry.type !== 'session_meta') currentTurnId = `turn-${lineIndex}`;
    if (!currentTurnId) continue;
    const bounds = turns.get(currentTurnId);
    turns.set(currentTurnId, {
      startedAt: bounds?.startedAt ?? timestamp,
      completedAt: timestamp,
    });

    const item = paginatedItem(entry, payload, lineIndex, outputs);
    if (item) items.push({ turnId: currentTurnId, item });
  }

  return {
    turns: [...turns.entries()].map(([id, bounds]) => ({
      id,
      items: [],
      itemsView: 'notLoaded',
      status: 'completed',
      error: null,
      startedAt: bounds.startedAt,
      completedAt: bounds.completedAt,
      durationMs: Math.max(0, bounds.completedAt - bounds.startedAt),
    })),
    items,
  };
}

function paginatedItem(
  entry: Record<string, unknown>,
  payload: Record<string, unknown> | null,
  lineIndex: number,
  outputs: ReadonlyMap<string, unknown>,
): Record<string, unknown> | null {
  if (entry.type === 'event_msg' && payload?.type === 'context_compacted') {
    return { type: 'contextCompaction', id: `compaction-${lineIndex}` };
  }
  if (entry.type !== 'response_item' || !payload) return null;
  const id = stringValue(payload.id) ?? stringValue(payload.call_id) ?? `item-${lineIndex}`;
  if (payload.type === 'message') {
    const content = arrayValue(payload.content);
    if (payload.role === 'user') {
      return {
        type: 'userMessage',
        id,
        content: content.flatMap((part) => {
          const value = recordValue(part);
          const text = value ? stringValue(value.text) : null;
          return text ? [{ type: 'text', text }] : [];
        }),
      };
    }
    if (payload.role === 'assistant') {
      return {
        type: 'agentMessage',
        id,
        text: content.flatMap((part) => {
          const value = recordValue(part);
          const text = value ? stringValue(value.text) : null;
          return text ? [text] : [];
        }).join('\n'),
        phase: null,
        memoryCitation: null,
      };
    }
  }
  if (payload.type === 'reasoning') {
    return {
      type: 'reasoning',
      id,
      summary: responseTextParts(payload.summary),
      content: responseTextParts(payload.content),
    };
  }
  if (payload.type === 'function_call') {
    const callId = stringValue(payload.call_id) ?? id;
    return {
      type: 'commandExecution',
      id: callId,
      command: functionCallCommand(payload),
      cwd: '/',
      processId: null,
      source: 'agent',
      status: 'completed',
      commandActions: [],
      aggregatedOutput: outputText(outputs.get(callId)),
      exitCode: 0,
      durationMs: 0,
    };
  }
  return null;
}

function nativePathForThread(threadId: string): string | null {
  const loaded = startedThreads.get(threadId);
  if (loaded) return loaded;
  return discoverCodexThreads().find((thread) => thread.id === threadId)?.path ?? null;
}

function responseItemTurnId(payload: Record<string, unknown>): string | null {
  const metadata = recordValue(payload.internal_chat_message_metadata_passthrough);
  return metadata ? stringValue(metadata.turn_id) : null;
}

function responseTextParts(value: unknown): string[] {
  return arrayValue(value).flatMap((part) => {
    if (typeof part === 'string') return part ? [part] : [];
    const record = recordValue(part);
    const text = record ? stringValue(record.text) : null;
    return text ? [text] : [];
  });
}

function functionCallCommand(payload: Record<string, unknown>): string {
  const rawArguments = stringValue(payload.arguments);
  if (!rawArguments) return stringValue(payload.name) ?? 'tool';
  try {
    const args = recordValue(JSON.parse(rawArguments));
    const command = args?.command;
    if (typeof command === 'string') return command;
    if (Array.isArray(command)) return command.map(String).join(' ');
  } catch {
    return rawArguments;
  }
  return rawArguments;
}

function outputText(value: unknown): string | null {
  if (typeof value === 'string') return value;
  return value === undefined ? null : JSON.stringify(value);
}

function resolveFakeCodexHome(): string {
  const configured = process.env.CODEX_HOME;
  if (!configured) return join(process.env.HOME ?? '', '.codex');
  const quoted = JSON.stringify(configured);
  let info: ReturnType<typeof statSync>;
  try {
    info = statSync(configured);
  } catch (error) {
    const message = (error as { code?: string } | null)?.code === 'ENOENT'
      ? `CODEX_HOME points to ${quoted}, but that path does not exist`
      : `failed to read CODEX_HOME ${quoted}: ${error instanceof Error ? error.message : String(error)}`;
    process.stderr.write(`${message}\n`);
    process.exit(1);
  }
  if (!info.isDirectory()) {
    process.stderr.write(`CODEX_HOME points to ${quoted}, but that path is not a directory\n`);
    process.exit(1);
  }
  return realpathSync(configured);
}

function selectedModelProvider(params: Record<string, unknown> | undefined): string {
  const fromParams = recordValue(params?.config)?.model_provider;
  if (typeof fromParams === 'string' && fromParams) return fromParams;
  const args = process.argv.slice(2);
  for (let index = args.length - 1; index >= 0; index--) {
    if (args[index] !== '--config') continue;
    const entry = args[index + 1] ?? '';
    if (!entry.startsWith('model_provider=')) continue;
    const value = entry.slice('model_provider='.length).trim();
    if (value.startsWith('"')) {
      try {
        const parsed: unknown = JSON.parse(value);
        if (typeof parsed === 'string' && parsed) return parsed;
      } catch {}
    }
    if (value) return value;
  }
  return 'openai';
}

function recordThreadStart(threadId: string, modelProvider: string): void {
  const logPath = process.env.INTEGRATION_CODEX_THREAD_STARTS_LOG;
  if (!logPath) return;
  appendFileSync(logPath, `${JSON.stringify({
    threadId,
    hasCodexHome: process.env.CODEX_HOME !== undefined,
    codexHome: process.env.CODEX_HOME ?? null,
    modelProvider,
  })}\n`);
}

function recordValue(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function arrayValue(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function stringValue(value: unknown): string | null {
  return typeof value === 'string' && value ? value : null;
}

function codexDiscoveryMode(): 'normal' | 'miss' | 'error' {
  if (process.env.INTEGRATION_CODEX_DISCOVERY_CONTROL !== '1') return 'normal';
  try {
    const mode = readFileSync(join(codexHome, 'integration-discovery-mode'), 'utf8').trim();
    return mode === 'miss' || mode === 'error' ? mode : 'normal';
  } catch {
    return 'normal';
  }
}

function discoverCodexThreads(): Array<{ id: string; path: string }> {
  const files: Array<{ id: string; path: string }> = [];
  collectRolloutFiles(join(codexHome, 'sessions'), files);
  return files.flatMap((candidate) => {
    try {
      const firstLine = readFileSync(candidate.path, 'utf8')
        .split('\n')
        .find((line) => line.trim());
      const entry = firstLine
        ? (JSON.parse(firstLine) as {
        type?: unknown;
        payload?: { id?: unknown };
          })
        : null;
      return entry?.type === 'session_meta' && entry.payload?.id === candidate.id
        ? [candidate]
        : [];
    } catch {
      return [];
    }
  });
}

function collectRolloutFiles(directory: string, files: Array<{ id: string; path: string }>): void {
  try {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      const filePath = join(directory, entry.name);
      if (entry.isDirectory()) {
        collectRolloutFiles(filePath, files);
        continue;
      }
      if (!entry.isFile()) continue;
      const parsed = parseCodexRolloutFileName(entry.name);
      if (parsed) files.push({ id: parsed.threadId, path: filePath });
    }
  } catch {
    return;
  }
}

function publishControlledApprovals(): void {
  if (!routingControlDirectory || !processRole || !processThreadId || !processTurnId) return;
  let entries: string[];
  try {
    entries = readdirSync(routingControlDirectory);
  } catch {
    return;
  }
  for (const entry of entries) {
    if (!entry.endsWith('.request.json') || emittedApprovalControls.has(entry)) continue;
    try {
      const control = JSON.parse(readFileSync(join(routingControlDirectory, entry), 'utf8')) as {
        target?: unknown;
        targetThreadId?: unknown;
        nativeTurn?: unknown;
        requestId?: unknown;
        command?: unknown;
        method?: unknown;
      };
      if (control.target !== processRole) continue;
      if (control.targetThreadId !== undefined && control.targetThreadId !== processThreadId) continue;
      if (typeof control.requestId !== 'number' || !Number.isSafeInteger(control.requestId)) continue;
      if (typeof control.command !== 'string' || !control.command) continue;
      if (control.method !== undefined && (typeof control.method !== 'string' || !control.method)) continue;
      const turnId = control.nativeTurn === 'interrupted' ? interruptedTurnId : processTurnId;
      if (!turnId) continue;
      emittedApprovalControls.add(entry);
      answeredApprovalControls.set(control.requestId, entry);
      notifyServerRequest(
        control.requestId,
        typeof control.method === 'string'
          ? control.method
          : 'item/commandExecution/requestApproval',
        {
          threadId: processThreadId,
          turnId,
          itemId: entry.slice(0, -'.request.json'.length),
          command: control.command,
        },
      );
      writeFileSync(join(routingControlDirectory, `${entry}.sent`), '');
    } catch {
      continue;
    }
  }
}

function publishControlledMessages(): void {
  if (!routingControlDirectory || !processRole || !processThreadId || !processTurnId) return;
  let entries: string[];
  try {
    entries = readdirSync(routingControlDirectory);
  } catch {
    return;
  }
  for (const entry of entries) {
    if (!entry.endsWith('.message.json') || emittedMessageControls.has(entry)) continue;
    try {
      const control = JSON.parse(readFileSync(join(routingControlDirectory, entry), 'utf8')) as {
        target?: unknown;
        targetThreadId?: unknown;
        nativeTurn?: unknown;
        content?: unknown;
      };
      if (control.target !== processRole) continue;
      if (control.targetThreadId !== undefined && control.targetThreadId !== processThreadId) continue;
      if (typeof control.content !== 'string' || !control.content) continue;
      const turnId = control.nativeTurn === 'interrupted' ? interruptedTurnId : processTurnId;
      if (!turnId) continue;
      emittedMessageControls.add(entry);
      notify('item/completed', {
        threadId: processThreadId,
        turnId,
        item: {
          type: 'agentMessage',
          id: entry.slice(0, -'.message.json'.length),
          text: control.content,
          phase: null,
          memoryCitation: null,
        },
      });
      writeFileSync(join(routingControlDirectory, `${entry}.sent`), '');
    } catch {
      continue;
    }
  }
}

function notifyServerRequest(id: number, method: string, params: Record<string, unknown>): void {
  process.stdout.write(`${JSON.stringify({ id, method, params })}\n`);
}

function recordApprovalResponse(id: number, result: unknown, error: unknown): void {
  const control = answeredApprovalControls.get(id);
  if (!routingControlDirectory || !control) return;
  answeredApprovalControls.delete(id);
  const responsePath = join(routingControlDirectory, `${control}.response.json`);
  const temporaryPath = `${responsePath}.${process.pid}.tmp`;
  writeFileSync(
    temporaryPath,
    JSON.stringify({ result: result ?? null, error: error ?? null }),
  );
  renameSync(temporaryPath, responsePath);
}
