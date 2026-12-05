import { appendFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { parseTerminalStreamServerMessage, terminalIdForMessage } from '../../contract/terminal.js';
import { newTurnAccepted, turnAction, type ActionIdentity, type TurnAction } from './action-order.js';
import { contractHeaders, decodeBody, textOrBytes, type CapturedBody } from './capture.js';
import { normalizeBody, normalizeValue, type Normalization } from './normalize.js';
import { replyTypes } from './receive-order.js';
import { currentTraceTest, type TraceTest } from './trace-context.js';
import {
  aliasCodexReadlineEchoes, aliasOpenCodePermissionIds, CODEX_READLINE_MARKER, OPENCODE_PERMISSIONS_SUITE,
  OPENCODE_TURN_MARKER_LABEL, traceId,
  type FixtureAliasKind, type FixtureTraceAlias,
} from './trace-literals.js';
import { traceGroup } from './trace-unstable.js';
import { isObject, type Json } from './wildcard.js';

export { currentTraceTest, installTraceTestContext } from './trace-context.js';

export interface TraceRecord {
  test: string;
  occurrence?: number;
  order: number;
  stream: 'http' | 'replies' | 'broadcasts' | 'action-reply';
  group?: string;
  socket?: number;
  afterControllerRestart?: true;
  request?: string;
  contractIds?: Record<string, string>;
  action?: { kind: TurnAction; sent: number };
  actionIds?: ActionIdentity;
  fixtureAliases?: readonly FixtureTraceAlias[];
  value: Json;
}

function write(directory: string, test: TraceTest, record: Omit<TraceRecord, 'test' | 'occurrence'>): void {
  const file = join(directory, `${test.suite}.jsonl`);
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  appendFileSync(file, `${JSON.stringify({ test: test.name, occurrence: test.occurrence, ...record })}\n`, { mode: 0o600 });
}

const FIXTURE_PATH = /(?:\/[^/\s"'\\?&=#]+)*\/garcon-[\w-]+-[a-zA-Z0-9]{6}\b/g;
const LOOPBACK = /\b(https?|wss?):\/\/(?:127\.0\.0\.1|localhost):(\d+)\b/g;
const CHAT_ID = /\b\d{16}\b/g;
const FIXTURE_PROVIDER = /\bintegration_fake_[a-z0-9_]+_[0-9a-f]{6}\b/g;
const SCRIPTED_MARKER = new RegExp(`(SCRIPTED_(?:(?:CODEX|OPENCODE_PERMISSION|${OPENCODE_TURN_MARKER_LABEL})_[A-Z_]+|PI_[A-Z0-9_]+))_[0-9a-f]{32}\\b`, 'g');
const LEGACY_SCRIPTED_MARKER = /(SCRIPTED_(?:CLAUDE|OPENCODE_COMPACTION)_[A-Z_]+)_[0-9a-f]{32}\b/g;

export function aliasTraceFixture(kind: FixtureAliasKind, literal: string, ...otherForms: string[]): void {
  const test = currentTraceTest();
  if (!test || !literal) return;
  for (const form of [literal, ...otherForms]) {
    test.fixtureAliases.set(form, { kind, literal: form, replacement: traceId(test.ids, kind, form) });
  }
}

export function registerCodexReadlineMarker(marker: string): void {
  if (CODEX_READLINE_MARKER.test(marker)) currentTraceTest()?.readlineMarkers.add(marker);
}

function traceNormalization(test: TraceTest, value: Json, origin: string, token: string | null, now: Date, fixtureDay?: string): Normalization {
  const text = JSON.stringify(value);
  const carried = new Map<string, string>([[origin, '{{origin}}']]);
  if (token) carried.set(token, '{{token}}');
  for (const [path] of text.matchAll(FIXTURE_PATH)) {
    const name = traceId(test.ids, 'fixture', path);
    carried.set(path, name);
    carried.set(encodeURIComponent(path), name);
  }
  for (const [url, protocol, port] of text.matchAll(LOOPBACK)) {
    if (url !== origin) carried.set(url, `${protocol}://{{loopback}}:${traceId(test.ids, 'port', port)}`);
  }
  for (const [id] of text.matchAll(CHAT_ID)) {
    if (Math.abs(Number(id) / 1000 - now.getTime()) < 3_600_000) carried.set(id, traceId(test.ids, 'chatId', id));
  }
  for (const [id] of text.matchAll(FIXTURE_PROVIDER)) carried.set(id, traceId(test.ids, 'providerId', id));
  for (const [marker, label] of text.matchAll(SCRIPTED_MARKER)) carried.set(marker, `${label}_${traceId(test.ids, 'marker', marker)}`);
  for (const [marker, label] of text.matchAll(LEGACY_SCRIPTED_MARKER)) carried.set(marker, `${label}_{{marker}}`);
  const localDay = [now.getFullYear(), now.getMonth() + 1, now.getDate()].map((part) => String(part).padStart(2, '0')).join('-');
  const observedDays = new Set([now.toISOString().slice(0, 10), localDay]);
  if (fixtureDay) observedDays.add(fixtureDay);
  const days = [...observedDays].map((day) => [day, '{{today}}'] as const);
  return { carried: [...carried].sort(([left], [right]) => right.length - left.length), days, fixtureAliases: [...test.fixtureAliases.values()] };
}

function sanitize(body: CapturedBody, redact: (value: Json) => Json): CapturedBody {
  return body.kind === 'json' ? { ...body, value: redact(body.value) } : body;
}

function normalizeTerminalBroadcast(test: TraceTest, raw: Json, normalized: Json): void {
  const frame = parseTerminalStreamServerMessage(raw);
  if (!frame || !isObject(normalized)) return;
  const terminalId = terminalIdForMessage(frame);
  if (terminalId) {
    const owner = isObject(normalized.terminal) ? normalized.terminal : normalized;
    owner.terminalId = traceId(test.ids, 'terminalId', terminalId);
  }
  if (frame.attachmentId) normalized.attachmentId = traceId(test.ids, 'attachmentId', frame.attachmentId);
  if (frame.type === 'terminal-output') normalized.data = frame.data;
  if (frame.type === 'terminal-attached' && Array.isArray(normalized.replay)) {
    for (const [index, chunk] of normalized.replay.entries()) {
      if (isObject(chunk)) chunk.data = frame.replay[index]!.data;
    }
  }
}

function actionIdentity(test: TraceTest, raw: Record<string, unknown>): ActionIdentity | undefined {
  if (typeof raw.chatId !== 'string') return;
  const chat = traceId(test.ids, 'actionChat', raw.chatId);
  return {
    chat,
    ...(typeof raw.turnId === 'string' ? { turn: traceId(test.ids, 'actionTurn', raw.turnId) } : {}),
    ...(typeof raw.clientRequestId === 'string' ? { request: traceId(test.ids, 'actionRequest', raw.clientRequestId) } : {}),
  };
}

export class ClientTrace {
  readonly #requestTests = new Map<string, { test: TraceTest; request: string }>();
  readonly #viewIds = new WeakMap<TraceTest, Map<string, Map<string, string>>>();
  readonly #fixtureDate?: Intl.DateTimeFormat;
  #socketTest: TraceTest | undefined;
  #socket = Symbol();
  #afterControllerRestart = false;

  constructor(
    private readonly directory: string,
    private readonly origin: string,
    private readonly token: string | null,
    private readonly redact: (value: Json) => Json,
    fixtureTimeZone?: string,
  ) {
    if (fixtureTimeZone) {
      this.#fixtureDate = new Intl.DateTimeFormat('en-CA', {
        timeZone: fixtureTimeZone, year: 'numeric', month: '2-digit', day: '2-digit',
      });
    }
  }

  async http(url: URL, init: RequestInit, headers: Headers, send: (init: RequestInit) => Promise<Response>): Promise<Response> {
    const test = currentTraceTest();
    if (!test || test.finished) return send(init);
    const order = test.next++;
    const socket = this.#socketId(test);
    const now = new Date();
    let bodyToRead = init.body;
    if (init.body instanceof ReadableStream) {
      const [bodyToSend, copy] = init.body.tee();
      init = { ...init, body: bodyToSend };
      bodyToRead = copy;
    }
    const sent = bodyToRead == null ? null : new Response(bodyToRead);
    const response = send(init);
    const capture = response.then(async (result) => {
      const [sentBytes, receivedBytes] = await Promise.all([sent?.bytes(), result.clone().bytes()]);
      const requestBody = sanitize(textOrBytes(sentBytes ?? new Uint8Array(), headers.get('content-type') ?? sent?.headers.get('content-type') ?? ''), this.redact);
      const decoded = 'decompress' in init && init.decompress === false
        ? decodeBody(receivedBytes, result.headers.get('content-encoding'))
        : receivedBytes;
      const body = sanitize(textOrBytes(decoded, result.headers.get('content-type') ?? ''), this.redact);
      const payload = {
        request: { method: init.method ?? 'GET', path: url.pathname + url.search },
        status: result.status,
        headers: contractHeaders(result.headers),
      };
      test.writes[order] = () => {
        const extra = traceNormalization(test, { ...payload, requestBody, body, query: [...url.searchParams.values()] },
          this.origin, this.token, now, this.#fixtureDate?.format(now));
        write(this.directory, test, {
          order,
          stream: 'http',
          socket,
          value: { ...normalizeValue(payload, extra) as Record<string, Json>, requestBody: normalizeBody(requestBody, extra), body: normalizeBody(body, extra) },
        });
      };
    }, () => undefined);
    test.pending.push(capture);
    void capture.catch(() => undefined);
    return response;
  }

  beginAction(method: string, path: string, body: unknown, connected: boolean):
  ((ok: boolean, parsed: unknown, connected: boolean) => void) | undefined {
    const kind = turnAction(method, path, body);
    const test = currentTraceTest();
    if (!kind || !test || test.finished) return;
    const sent = test.next++;
    const socket = connected ? this.#socketId(test) : undefined;
    const generation = this.#socket;
    return (ok, parsed, stillConnected) => {
      if (test.finished || !newTurnAccepted(ok, parsed)) return;
      const order = test.next++;
      const sameSocket = stillConnected && this.#socket === generation ? socket : undefined;
      test.writes[order] = () => write(this.directory, test, {
        order, socket: sameSocket, stream: 'action-reply', action: { kind, sent }, actionIds: actionIdentity(test, parsed), value: null,
      });
    };
  }

  reconnect(afterControllerRestart = false): void {
    this.#requestTests.clear();
    this.#socket = Symbol();
    this.#afterControllerRestart = afterControllerRestart;
    this.#socketTest = currentTraceTest();
    if (this.#socketTest) this.#socketId(this.#socketTest);
  }

  currentSocketId(): number | undefined {
    const test = currentTraceTest();
    return test && !test.finished ? this.#socketId(test) : undefined;
  }

  #socketId(test: TraceTest): number {
    const id = test.sockets.get(this.#socket) ?? test.sockets.size + 1;
    test.sockets.set(this.#socket, id);
    return id;
  }

  send(message: unknown): void {
    const test = currentTraceTest();
    const id = (message as { clientRequestId?: unknown }).clientRequestId;
    if (test && !test.finished && typeof id === 'string') {
      this.#requestTests.set(id, { test, request: traceId(test.ids, `requestOnSocket${this.#socketId(test)}-`, id) });
    }
  }

  receive(message: Record<string, unknown>): boolean {
    const id = message.clientRequestId;
    const replyTest = typeof id === 'string' ? this.#requestTests.get(id) : undefined;
    const test = replyTest?.test ?? currentTraceTest() ?? this.#socketTest;
    if (!test || test.finished) return false;
    if (!replyTest && typeof id === 'string' && typeof message.type === 'string' && replyTypes.has(message.type)) return false;
    const order = test.next++;
    const now = new Date();
    const raw = this.redact(message as Json);
    const chatId = typeof message.chatId === 'string' ? message.chatId : null;
    const type = String(message.type);
    const socket = this.#socketId(test);
    const afterControllerRestart = this.#afterControllerRestart;
    test.writes[order] = () => {
      const extra = traceNormalization(test, raw, this.origin, this.token, now, this.#fixtureDate?.format(now));
      const value = normalizeValue(raw, extra);
      if (!replyTest && test.suite === OPENCODE_PERMISSIONS_SUITE) aliasOpenCodePermissionIds(value, test.ids);
      if (!replyTest && test.readlineMarkers.size) aliasCodexReadlineEchoes(value, test.readlineMarkers, test.ids);
      if (!replyTest && type.startsWith('terminal-')) normalizeTerminalBroadcast(test, raw, value);
      const normalizedChat = chatId === null ? null : normalizeValue(chatId, extra) as string;
      const contractIds: Record<string, string> = {};
      if (isObject(raw) && normalizedChat !== null) {
        const chats = this.#viewIds.get(test) ?? new Map<string, Map<string, string>>();
        if (!this.#viewIds.has(test)) this.#viewIds.set(test, chats);
        const ids = chats.get(normalizedChat) ?? new Map<string, string>();
        if (!chats.has(normalizedChat)) chats.set(normalizedChat, ids);
        for (const key of ['previousTranscriptViewId', 'transcriptViewId'] as const) {
          if (typeof raw[key] === 'string') contractIds[key] = traceId(ids, 'view', raw[key]);
        }
        if (typeof raw.turnId === 'string') contractIds.turnId = traceId(ids, 'turn', raw.turnId);
        if (type === 'chat-transient-feed-mutation' && isObject(raw.mutation)) {
          const target = isObject(raw.mutation.row) ? raw.mutation.row : raw.mutation;
          if (typeof target.permissionOccurrenceId === 'string') contractIds.permissionOccurrenceId = traceId(ids, 'permission', target.permissionOccurrenceId);
          if (typeof target.runId === 'string') contractIds.permissionRunId = traceId(ids, 'turn', target.runId);
        }
        if (typeof raw.serverInstanceId === 'string') contractIds.serverInstanceId = traceId(test.ids, 'serverInstance', raw.serverInstanceId);
      }
      const contract = Object.keys(contractIds).length ? { contractIds } : {};
      const actionIds = !replyTest && (type === 'chat-processing-updated' || type === 'chat-messages'
        || type === 'agent-run-finished' || type === 'agent-run-failed') ? actionIdentity(test, message) : undefined;
      write(this.directory, test, replyTest
        ? { order, stream: 'replies', socket, value, request: replyTest.request, ...contract }
        : { order, stream: 'broadcasts', group: traceGroup(normalizedChat, type), socket, value, actionIds, ...contract,
            ...(afterControllerRestart ? { afterControllerRestart: true } : {}),
            ...(type === 'terminal-attached' && test.fixtureAliases.size ? { fixtureAliases: extra.fixtureAliases } : {}) });
    };
    return true;
  }
}
