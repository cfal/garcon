import { createHmac, randomBytes } from 'node:crypto';
import { request as httpRequest, validateHeaderName, validateHeaderValue, type IncomingMessage } from 'node:http';
import { gunzipSync, inflateSync, zstdDecompressSync } from 'node:zlib';
import { parseTerminalStreamClientMessage, parseTerminalStreamServerMessage } from '../../contract/terminal.js';
import { webSocketProtocolsForAuth } from '../../contract/ws-auth.js';
import type { StartedServer } from './environment.js';
import { captureHeadResponse } from './head-response.js';
import { byteBody, httpFraming, InvalidHttpFraming, validateBodyLength, validateHeadHeaders, validateRange } from './http-framing.js';
import { expandJson, expandPlaceholders, type Placeholders } from './placeholders.js';
import { ReloadCapture } from './reload-capture.js';
import { reloadCaptureRequest, type HttpStep, type RequestAuth, type ScenarioStep, type WebSocketStep } from './scenario.js';
import { isObject, type Json } from './wildcard.js';

// Response headers that are part of the contract. Per-response headers such as
// Date are left out. Content-Length is compared only for uncompressed bodies,
// since compressed lengths depend on the encoder and the decoded body is
// compared instead.
const CONTRACT_HEADERS = [
  'accept-ranges',
  'access-control-allow-origin',
  'cache-control',
  'content-disposition',
  'content-encoding',
  'content-range',
  'content-security-policy',
  'content-type',
  'etag',
  'last-modified',
  'link',
  'location',
  'referrer-policy',
  'retry-after',
  'sec-websocket-protocol',
  'set-cookie',
  'vary',
  'www-authenticate',
  'x-content-type-options',
  'x-frame-options',
  'x-garcon-executor-instance',
  'x-garcon-file-list-truncated',
  'x-garcon-file-revision',
  'x-robots-tag',
];

const DEFAULT_QUIET_MS = 400;
const WS_CAPTURE_DEADLINE_MS = 15_000;
const MAX_TEXT_BODY = 64 * 1024;

export type CapturedBody =
  | { kind: 'empty' }
  | { kind: 'json'; value: Json }
  | { kind: 'text'; value: string }
  // Too large to record whole. It is normalized like any other text and then
  // kept as a digest.
  | { kind: 'large-text'; value: string }
  | { kind: 'bytes'; sha256: string; length: number };

export interface CapturedExchange {
  request: { method: string; path: string; auth: RequestAuth; rawHeaders?: HttpStep['rawHeaders'] };
  status: number;
  headers: Record<string, string>;
  // Available to later request placeholders, not part of the golden.
  rawHeaders?: Headers;
  body: CapturedBody;
}

type WireHead = { status: number; headers: Record<string, string>; bodyBytes: number };
export interface HeadLengthEvidence {
  head: WireHead;
  identityHead: WireHead;
  identityGet: { status: number; headers: Record<string, string>; bodyBase64: string };
}

export interface CapturedSocket {
  request: { path: string; auth: RequestAuth; protocols: string[]; activateChat?: string };
  opened: boolean;
  protocol: string;
  frames: Json[];
  activation?: Pick<CapturedExchange, 'status' | 'headers' | 'body'> | { error: string };
  // How the server closed a connection it had accepted. Null for a refused
  // upgrade: the client makes up a close code and reason for one, so they are
  // not the server's behavior.
  close: { code: number; reason: string } | null;
  // The HTTP response to a refused upgrade, which WebSocket clients hide.
  refusal: { status: number; contentType: string | null; body: string } | null;
  rawHeaders?: Headers;
}

export type Capture = CapturedExchange | CapturedSocket;

export class IncompleteWebSocketCapture extends Error {}
export interface ReloadCaptureEvidence {
  request: ReloadCapture['request'];
  frames: ReloadCapture['raw'];
  rawCount: number;
  retainedCount: number;
  elapsedMs: number;
  stop: string;
  close: CapturedSocket['close'];
}

function base64Url(input: string | Buffer): string {
  return Buffer.from(input).toString('base64url');
}

// A well-formed HS256 token signed with an unrelated secret. A port must
// reject it exactly as the original does.
function forgedToken(username: string): string {
  const header = base64Url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const now = Math.floor(Date.now() / 1000);
  const payload = base64Url(JSON.stringify({ userId: 1, username, iat: now, exp: now + 3600 }));
  const signature = createHmac('sha256', randomBytes(32)).update(`${header}.${payload}`).digest('base64url');
  return `${header}.${payload}.${signature}`;
}

function tokenFor(server: StartedServer, auth: RequestAuth): string | null {
  if (auth === 'none') return null;
  if (auth === 'forged') return forgedToken(server.credentials.username);
  return server.token;
}

function requestUrl(server: StartedServer, step: HttpStep | WebSocketStep, placeholders: Placeholders): string {
  if ('originPath' in step && step.originPath !== undefined) {
    return `${server.origin}${expandPlaceholders(step.originPath, placeholders.values)}`;
  }
  const path = expandPlaceholders(step.path ?? '/', placeholders.values);
  return `${server.baseUrl}${path.startsWith('/') ? path : `/${path}`}`;
}

const TEXTUAL = /^(text\/|application\/(json|javascript|manifest\+json|xml)|image\/svg)/;

export function textOrBytes(bytes: Uint8Array, contentType: string): CapturedBody {
  if (bytes.length === 0) return { kind: 'empty' };
  if (!TEXTUAL.test(contentType)) return byteBody(bytes);
  let text: string;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return byteBody(bytes);
  }
  if (bytes.length > MAX_TEXT_BODY) return { kind: 'large-text', value: text };
  if (contentType.includes('json')) {
    try {
      return { kind: 'json', value: JSON.parse(text) as Json };
    } catch { /* Malformed JSON is recorded as text. */ }
  }
  return { kind: 'text', value: text };
}

export function contractHeaders(headers: Headers): Record<string, string> {
  const captured: Record<string, string> = {};
  for (const name of CONTRACT_HEADERS) {
    const value = headers.get(name);
    if (value !== null) captured[name] = value;
  }
  const length = headers.get('content-length');
  if (length !== null && !headers.has('content-encoding')) captured['content-length'] = length;
  return captured;
}

export function decodeBody(bytes: Uint8Array, encoding: string | null): Uint8Array {
  if (bytes.length === 0) return bytes;
  switch (encoding) {
    case 'gzip': return gunzipSync(bytes);
    case 'deflate': return inflateSync(bytes);
    case 'zstd': return zstdDecompressSync(bytes);
    default: return bytes;
  }
}

function incomingHeaders(response: IncomingMessage): Headers {
  const headers = new Headers();
  for (let index = 0; index < response.rawHeaders.length; index += 2) {
    headers.append(response.rawHeaders[index], response.rawHeaders[index + 1]);
  }
  return headers;
}

async function rawHttpResponse(url: URL, method: string, headers: string[], body: string | undefined, signal: AbortSignal) {
  // Fetch combines duplicate fields; node:http's flat header array writes
  // them as separate lines. This mode must supply its own Host and framing.
  const response = await new Promise<IncomingMessage>((resolve, reject) => {
    const outgoing = httpRequest(url, {
      method, headers, agent: false, signal,
    }, resolve);
    outgoing.on('error', reject);
    outgoing.end(body);
  });
  const chunks: Uint8Array[] = [];
  for await (const chunk of response) chunks.push(chunk);
  return { status: response.statusCode ?? 0, headers: incomingHeaders(response), bytes: Buffer.concat(chunks) };
}

async function captureHttp(server: StartedServer, step: HttpStep, placeholders: Placeholders,
  signal = AbortSignal.timeout(30_000), witnessHead?: (evidence: HeadLengthEvidence) => void): Promise<CapturedExchange> {
  const auth = step.auth ?? 'token';
  const headers = new Headers();
  for (const [name, value] of Object.entries(step.headers ?? {})) headers.set(name, expandPlaceholders(value, placeholders.values));
  const token = tokenFor(server, auth);
  if (token) headers.set('Authorization', `Bearer ${token}`);
  const raw = step.rawHeaders?.map(([name, value]): [string, string] => {
    const expanded = expandPlaceholders(value, placeholders.values);
    validateHeaderName(name);
    validateHeaderValue(name, expanded);
    return [name, expanded];
  });
  const hasHeader = (name: string) => headers.has(name) || raw?.some(([key]) => key.toLowerCase() === name);
  let body: string | undefined;
  if (step.json !== undefined) {
    body = expandPlaceholders(JSON.stringify(expandJson(step.json, placeholders)), placeholders.values);
    if (!hasHeader('content-type')) headers.set('Content-Type', 'application/json');
  } else if (step.body !== undefined) {
    body = expandPlaceholders(step.body, placeholders.values);
  }
  // Compression is requested explicitly unless the step chooses its own
  // Accept-Encoding; an empty value sends none.
  if (!hasHeader('accept-encoding')) headers.set('Accept-Encoding', 'gzip');
  const url = requestUrl(server, step, placeholders);
  let response: { status: number; headers: Headers; bytes: Uint8Array };
  if (step.method === 'HEAD') {
    if (body !== undefined) throw new InvalidHttpFraming('HEAD capture does not send a request body');
    const target = new URL(url);
    if (!hasHeader('host')) headers.set('Host', target.host);
    if (!hasHeader('connection')) headers.set('Connection', 'close');
    else if (![...headers, ...(raw ?? [])].some(([name, value]) => name.toLowerCase() === 'connection'
      && value.split(',').some(token => token.trim().toLowerCase() === 'close'))) {
      throw new InvalidHttpFraming('HEAD capture requires Connection: close');
    }
    if (!raw) {
      if (!headers.has('Accept')) headers.set('Accept', '*/*');
      if (!headers.has('User-Agent')) headers.set('User-Agent', `Bun/${Bun.version}`);
    }
    response = await captureHeadResponse(target, [...headers, ...(raw ?? [])], signal);
    if (witnessHead) {
      // The regular replay request keeps its negotiation. The companion pair
      // uses identical request headers and runs before the next scenario step.
      const identity = [...headers, ...(raw ?? [])].filter(([name]) => name.toLowerCase() !== 'accept-encoding');
      identity.push(['Accept-Encoding', 'identity']);
      const head = await captureHeadResponse(target, identity, signal);
      validateHeadHeaders(head.headers);
      const get = await rawHttpResponse(target, 'GET', identity.flat(), undefined, signal);
      const observedHead = ({ status, headers, bytes }: typeof response): WireHead =>
        ({ status, headers: contractHeaders(headers), bodyBytes: bytes.length });
      witnessHead({ head: observedHead(response), identityHead: observedHead(head),
        identityGet: { status: get.status, headers: contractHeaders(get.headers), bodyBase64: get.bytes.toString('base64') } });
    }
  } else if (raw) {
    const target = new URL(url);
    if (!hasHeader('host')) headers.set('Host', target.host);
    if (body !== undefined && !hasHeader('content-length') && !hasHeader('transfer-encoding')) {
      headers.set('Content-Length', String(Buffer.byteLength(body)));
    }
    response = await rawHttpResponse(target, step.method, [...headers, ...raw].flat(), body, signal);
  } else {
    // Redirects are recorded rather than followed. Decode the body ourselves
    // so encoders that produce different bytes for the same content compare equal.
    const fetched = await fetch(url, {
      method: step.method,
      headers,
      body,
      redirect: 'manual',
      decompress: false,
      signal,
    });
    response = { status: fetched.status, headers: fetched.headers, bytes: new Uint8Array(await fetched.arrayBuffer()) };
  }
  const contentType = response.headers.get('content-type');
  const framing = httpFraming(step.method, response.status, contentType);
  const head = step.method === 'HEAD';
  const length = response.headers.get('content-length');
  const transferEncoding = response.headers.get('transfer-encoding');
  let capturedBody: CapturedBody;
  if (head) {
    validateHeadHeaders(response.headers);
    capturedBody = { kind: 'empty' };
  } else if (framing === 'range') {
    validateRange(response.headers.get('content-range'), response.bytes.length, length, transferEncoding);
    capturedBody = byteBody(response.bytes);
  } else if (framing === '431') {
    validateBodyLength(response.bytes.length, length, transferEncoding);
    capturedBody = response.bytes.length ? byteBody(response.bytes) : { kind: 'empty' };
  } else {
    const bytes = decodeBody(response.bytes, response.headers.get('content-encoding'));
    capturedBody = textOrBytes(bytes, contentType ?? '');
  }
  const capturedHeaders = contractHeaders(response.headers);
  if (length !== null && (framing === 'range' || (framing === '431' && !head && capturedBody.kind === 'empty' && length === '0'))) {
    capturedHeaders['content-length'] = length;
  }
  return {
    request: {
      method: step.method, path: step.originPath ?? step.path ?? '/', auth,
      ...(step.rawHeaders ? { rawHeaders: step.rawHeaders } : {}),
    },
    status: response.status,
    headers: capturedHeaders,
    rawHeaders: response.headers,
    body: capturedBody,
  };
}

function parseFrame(data: unknown): Json {
  if (typeof data !== 'string') return { binaryLength: (data as ArrayBuffer).byteLength ?? 0 };
  try {
    return JSON.parse(data) as Json;
  } catch {
    return data;
  }
}

// Repeats a refused upgrade as a raw HTTP/1.1 request to record the status and
// body the WebSocket client does not expose. A refused upgrade has no side
// effects, so sending it twice is safe.
function captureRefusal(url: string, protocols: string[]): Promise<Pick<CapturedSocket, 'refusal' | 'rawHeaders'>> {
  return new Promise((resolve, reject) => {
    const outgoing = httpRequest(url.replace(/^ws/, 'http'), {
      headers: {
        Connection: 'Upgrade',
        Upgrade: 'websocket',
        'Sec-WebSocket-Version': '13',
        'Sec-WebSocket-Key': 'cGFyaXR5LWhhcm5lc3Mta2V5',
        ...(protocols.length > 0 ? { 'Sec-WebSocket-Protocol': protocols.join(', ') } : {}),
      },
      timeout: 5_000,
    });
    outgoing.on('response', async (response) => {
      let body = '';
      response.setEncoding('utf8');
      for await (const chunk of response) body += chunk;
      resolve({
        refusal: { status: response.statusCode ?? 0, contentType: response.headers['content-type'] ?? null, body },
        rawHeaders: incomingHeaders(response),
      });
    });
    // An upgrade that succeeds on the second attempt is recorded as such.
    outgoing.on('upgrade', (response, socket) => {
      socket.destroy();
      resolve({ refusal: { status: response.statusCode ?? 101, contentType: null, body: '' } });
    });
    outgoing.on('timeout', () => outgoing.destroy(new Error('The refused upgrade did not complete')));
    outgoing.on('error', reject);
    outgoing.end();
  });
}

async function captureWebSocket(server: StartedServer, step: WebSocketStep, placeholders: Placeholders,
  witnessReload?: (evidence: ReloadCaptureEvidence) => void): Promise<CapturedSocket> {
  const auth = step.auth ?? 'token';
  const protocols = step.protocols?.map((protocol) => expandPlaceholders(protocol, placeholders.values))
    ?? webSocketProtocolsForAuth(tokenFor(server, auth));
  const url = requestUrl(server, step, placeholders).replace(/^http/, 'ws');
  const frames: Json[] = [];
  const messages = (step.send ?? []).map((message) => expandJson(message, placeholders));
  const reloadRequest = step.waitForReloadTerminal ? reloadCaptureRequest(messages) : undefined;
  if (step.waitForReloadTerminal && !reloadRequest) throw new IncompleteWebSocketCapture('invalid expanded reload request');
  const reload = reloadRequest && new ReloadCapture(reloadRequest);
  const started = performance.now();
  const socket = new WebSocket(url, protocols);
  const requestIds = new Set((step.send ?? []).flatMap((message) =>
    isObject(message) && typeof message.clientRequestId === 'string' ? [message.clientRequestId] : []));
  const attachmentIds = new Set(messages.flatMap((message) => {
    const terminal = parseTerminalStreamClientMessage(message);
    return terminal?.attachmentId ? [terminal.attachmentId] : [];
  }));
  const activeChat = step.activateChat === undefined ? undefined : expandPlaceholders(step.activateChat, placeholders.values);
  let activation: Promise<NonNullable<CapturedSocket['activation']>> | undefined;
  let opened = false;
  const quietMs = step.quietMs ?? DEFAULT_QUIET_MS;

  const { reason: stopped, close: observedClose } = await new Promise<{ reason: string; close: CapturedSocket['close'] }>((resolve) => {
    let quietTimer: Timer | undefined;
    let finished = false;
    const finish = (reason: string, close: CapturedSocket['close'] = null) => {
      if (finished) return;
      finished = true;
      clearTimeout(quietTimer);
      clearTimeout(deadline);
      resolve({ reason, close });
    };
    const armQuietTimer = () => {
      clearTimeout(quietTimer);
      quietTimer = setTimeout(() => finish('quiet'), quietMs);
    };
    const deadline = setTimeout(() => finish('deadline'), WS_CAPTURE_DEADLINE_MS);
    socket.onopen = () => {
      if (finished) return;
      opened = true;
      if (activeChat !== undefined) {
        const path = `/api/v1/chats/messages?chatId=${encodeURIComponent(activeChat)}&purpose=activation`;
        activation = captureHttp(server, { method: 'GET', path, auth }, placeholders, AbortSignal.timeout(15_000)).then(
          ({ status, headers, body }) => ({ status, headers, body }),
          (error: unknown) => {
            finish('activation failure');
            return { error: error instanceof Error ? error.message : String(error) };
          },
        );
      }
      for (const message of messages) {
        socket.send(expandPlaceholders(JSON.stringify(message), placeholders.values));
      }
      if (activeChat === undefined && !reload) armQuietTimer();
    };
    socket.onmessage = (event) => {
      if (finished) return;
      const frame = parseFrame(event.data);
      const requestId = isObject(frame) ? frame.clientRequestId : undefined;
      const matched = typeof requestId === 'string' && (reload ? reload.request.clientRequestId === requestId : requestIds.has(requestId));
      const terminal = attachmentIds.size > 0 ? parseTerminalStreamServerMessage(frame) : null;
      const matchedTerminal = terminal?.attachmentId !== undefined && attachmentIds.has(terminal.attachmentId);
      const driftNotice = activeChat !== undefined && isObject(frame)
        && frame.type === 'chat-operational-notice' && frame.chatId === activeChat;
      if (!matched && !matchedTerminal && !driftNotice) return;
      if (reload) {
        const hadTerminal = reload.terminal;
        reload.observe(frame, performance.now() - started);
        if (reload.problem) finish('invalid reload exchange');
        else if (!hadTerminal && reload.terminal) armQuietTimer();
        return;
      }
      frames.push(frame);
      if (step.frames !== undefined && frames.length >= step.frames) {
        finish('frame limit');
      } else {
        armQuietTimer();
      }
    };
    socket.onclose = (event) => {
      finish('peer close', { code: event.code, reason: event.reason });
    };
  });
  const protocol = socket.protocol;
  if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) socket.close(1000);
  if (opened && reload) {
    witnessReload?.({ request: reload.request, frames: reload.raw, rawCount: reload.rawCount,
      retainedCount: reload.retained.length, elapsedMs: performance.now() - started, stop: stopped, close: observedClose });
    const detail = `reload request ${reload.request.clientRequestId} for chat ${reload.request.chatId}; ${reload.retained.length} retained`
      + ` of ${reload.rawCount} matching frames; last phase ${reload.lastPhase}`;
    if (reload.problem) throw new IncompleteWebSocketCapture(`${reload.problem}: ${detail}`);
    if (!reload.terminal) {
      const reason = observedClose ? `peer close ${observedClose.code} (${observedClose.reason})` : `${WS_CAPTURE_DEADLINE_MS} ms ${stopped}`;
      throw new IncompleteWebSocketCapture(`missing chat-reloaded or client-request-error after ${reason}: ${detail}`);
    }
    if (step.frames !== undefined && reload.retained.length > step.frames) {
      throw new IncompleteWebSocketCapture(`reload frame limit ${step.frames} exceeded: ${detail}`);
    }
  }
  const refusal = opened ? { refusal: null } : await captureRefusal(url, protocols);
  return {
    request: { path: step.path, auth, protocols: step.protocols ?? ['(default)'],
      ...(step.activateChat !== undefined ? { activateChat: step.activateChat } : {}) },
    opened,
    protocol,
    frames: reload?.retained ?? (step.frames === undefined ? frames : frames.slice(0, step.frames)),
    ...(activation !== undefined ? { activation: await activation } : {}),
    close: opened ? observedClose : null,
    ...refusal,
  };
}

async function waitForChatMetadata(server: StartedServer, step: HttpStep, placeholders: Placeholders): Promise<void> {
  const chatId = new URL(requestUrl(server, step, placeholders)).searchParams.get('chatId');
  if (!chatId) throw new Error('Waiting for chat metadata requires a chat ID');
  const list: HttpStep = { method: 'GET', path: '/api/v1/chats', auth: step.auth ?? 'token' };
  const signal = AbortSignal.timeout(10_000);
  // Startup repair can broadcast before the test connects. The refreshed list
  // retains a positive signal: lastActivityAt is null until metadata is valid.
  while (!signal.aborted) {
    const capture = await captureHttp(server, list, placeholders, signal);
    if (capture.status !== 200 || capture.body.kind !== 'json'
      || !isObject(capture.body.value) || !Array.isArray(capture.body.value.sessions)) {
      throw new Error('The chat list could not be read while waiting for metadata repair');
    }
    const ready = capture.body.value.sessions.some((chat) => isObject(chat) && chat.id === chatId
      && isObject(chat.activity) && typeof chat.activity.lastActivityAt === 'string'
      && chat.activity.lastActivityAt.length > 0);
    if (ready) return;
    await Bun.sleep(25);
  }
  throw new Error(`Chat ${chatId} metadata did not become available after startup repair`);
}

export async function captureStep(server: StartedServer, step: ScenarioStep, placeholders: Placeholders,
  witnesses?: { head?: (evidence: HeadLengthEvidence) => void; reload?: (evidence: ReloadCaptureEvidence) => void }): Promise<Capture> {
  if (step.http) {
    if (step.http.waitForModelRequest) {
      if (!server.waitForModelRequest) throw new Error('No held model turn to wait for');
      await server.waitForModelRequest();
    }
    if (step.http.waitForChatMetadata) await waitForChatMetadata(server, step.http, placeholders);
    if (step.http.waitForQueueFailure) {
      const entryId = expandPlaceholders(step.http.waitForQueueFailure, placeholders.values);
      const signal = AbortSignal.timeout(10_000);
      for (;;) {
        const capture = await captureHttp(server, step.http, placeholders, signal);
        if (capture.status !== 200 || capture.body.kind !== 'json') return capture;
        const body = capture.body.value;
        const control = isObject(body) && body.control;
        const queue = isObject(control) && control.queue;
        const pause = isObject(queue) && queue.pause;
        if (isObject(pause) && pause.kind === 'queued-turn-failed' && pause.entryId === entryId) return capture;
        await Bun.sleep(25);
      }
    }
    if (!step.http.waitForTurnReceipt) return captureHttp(server, step.http, placeholders, undefined, witnesses?.head);
    server.releaseModelResponse?.();
    const signal = AbortSignal.timeout(10_000);
    for (;;) {
      const capture = await captureHttp(server, step.http, placeholders, signal);
      if (capture.status !== 200 || capture.body.kind !== 'json'
        || !isObject(capture.body.value) || capture.body.value.state !== 'pending') return capture;
      await Bun.sleep(25);
    }
  }
  return captureWebSocket(server, step.ws!, placeholders, witnesses?.reload);
}
