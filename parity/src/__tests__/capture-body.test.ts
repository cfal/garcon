import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createServer, Socket, type AddressInfo } from 'node:net';
import { gzipSync } from 'node:zlib';
import { describe, expect, spyOn, test } from 'bun:test';
import { captureStep, textOrBytes, type Capture } from '../capture.js';
import type { StartedServer } from '../environment.js';
import { mergeRuns } from '../golden.js';
import { byteBody, InvalidHttpFraming, validateRange } from '../http-framing.js';
import { normalizeCapture } from '../normalize.js';
import { resolvePlaceholders } from '../placeholders.js';
import { compareScenario } from '../report.js';
import type { ScenarioStep } from '../scenario.js';
import { expandTraps } from '../traps.js';
import type { Json } from '../wildcard.js';

const server = {
  origin: 'http://127.0.0.1:4100',
  baseUrl: 'http://127.0.0.1:4100',
  port: '4100',
  token: 'session-token',
  credentials: { username: 'parity', password: 'secret-password' },
  dirs: {
    root: '/tmp/garcon-parity-1',
    configDir: '/tmp/garcon-parity-1/config',
    workspaceDir: '/tmp/garcon-parity-1/workspace',
    projectDir: '/tmp/garcon-parity-1/project',
    homeDir: '/tmp/garcon-parity-1/home',
  },
  fixture: [],
  pid: 4100,
  startupMs: 1,
  logs: () => '',
  shutdown: async () => true,
      restart: async () => {
        throw new Error('The stand-in is never restarted');
      },
  dispose: async () => undefined,
  stop: async () => undefined,
} satisfies StartedServer;

const sha256 = (bytes: Uint8Array | string) => createHash('sha256').update(bytes).digest('hex');

test.each([['automatic', false], ['explicit', true]] as const)('sends duplicate raw fields in wire order (%s credential)', async (_label, explicit) => {
  const payload = { write: '\u96ea' };
  const observed = Promise.withResolvers<{ lines: string[]; body: string }>();
  const probe = createServer((socket) => {
    let bytes = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      bytes = Buffer.concat([bytes, typeof chunk === 'string' ? Buffer.from(chunk) : chunk]);
      const endOfHead = bytes.indexOf('\r\n\r\n');
      if (endOfHead === -1 || bytes.length < endOfHead + 4 + Buffer.byteLength(JSON.stringify(payload))) return;
      observed.resolve({ lines: bytes.subarray(0, endOfHead).toString().split('\r\n'), body: bytes.subarray(endOfHead + 4).toString() });
      const reply = gzipSync('{"read":true}');
      socket.end(Buffer.concat([
        Buffer.from(`HTTP/1.1 401 Unauthorized\r\nContent-Length: ${reply.length}\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n`),
        reply,
      ]));
    });
  });
  probe.listen(0, '127.0.0.1');
  await once(probe, 'listening');
  try {
    const port = String((probe.address() as AddressInfo).port);
    const origin = `http://127.0.0.1:${port}`;
    const target = { ...server, port, origin, baseUrl: origin };
    const rawHeaders: [string, string][] = [
      ...(explicit ? [['Authorization', 'Bearer {{token}}'] as [string, string]] : []),
      ['Content-Type', 'application/json'],
      ['Authorization', 'Bearer {{username}}-other'],
      ['Content-Type', 'application/synthetic'],
    ];
    const step: ScenarioStep = { name: 'raw', http: {
      method: 'POST', path: '/sample?q=test', json: payload, rawHeaders, ...(explicit ? { auth: 'none' } : {}),
    } };
    const result = await captureStep(target, step, resolvePlaceholders(target, step, new Map(), new Date()));
    const wire = await observed.promise;
    expect(wire.lines[0]).toBe('POST /sample?q=test HTTP/1.1');
    expect(wire.lines.map((line) => line.split(': ', 2)[0].toLowerCase())).toContain('host');
    expect(wire.lines.filter((line) => /^(authorization|content-type):/i.test(line)).map((line) => line.slice(line.indexOf(': ') + 2)))
      .toEqual(['Bearer session-token', 'application/json', 'Bearer parity-other', 'application/synthetic']);
    expect(wire.body).toBe(JSON.stringify(payload));
    expect(result).toMatchObject({ status: 401, request: { rawHeaders }, body: { kind: 'json', value: { read: true } } });
  } finally {
    await new Promise<void>((resolve) => probe.close(() => resolve()));
  }
});

test('rejects a line break in a raw header value before sending the request', async () => {
  const step: ScenarioStep = { name: 'bad-header', http: {
    method: 'GET', rawHeaders: [['X-Probe', 'first\r\nsecond']],
  } };
  const placeholders = resolvePlaceholders(server, step, new Map(), new Date());
  await expect(captureStep(server, step, placeholders)).rejects.toThrow('Invalid character');
});

test('captures HEAD representation headers with default and explicit negotiation', async () => {
  const bytes = Buffer.from(' { "label": "雪" }\n');
  const requests: string[][] = [];
  const probe = createServer(socket => {
    let request = '';
    socket.on('data', chunk => {
      request += chunk.toString('latin1');
      if (!request.includes('\r\n\r\n')) return;
      const lines = request.toLowerCase().split('\r\n');
      requests.push(lines);
      const headers = Buffer.from(`HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${bytes.length}\r\nConnection: close\r\n\r\n`);
      socket.end(lines[0]?.startsWith('get ') ? Buffer.concat([headers, bytes]) : headers);
    });
  });
  probe.listen(0, '127.0.0.1');
  await once(probe, 'listening');
  try {
    const port = String((probe.address() as AddressInfo).port);
    const origin = `http://127.0.0.1:${port}`;
    const target = { ...server, port, origin, baseUrl: origin };
    const path = '/api/v1/app/settings';
    const encoding = { 'Accept-Encoding': 'identity' };
    const head = { status: 200, headers: { 'content-length': String(bytes.length) }, body: { kind: 'empty' } };
    for (const http of [
      { method: 'HEAD', path },
      { method: 'HEAD', path, headers: encoding },
      { method: 'GET', path, headers: encoding },
    ] as const) {
      const step: ScenarioStep = { name: 'request', http };
      const result = await captureStep(target, step, resolvePlaceholders(target, step, new Map(), new Date()));
      expect(result).toMatchObject(http.method === 'HEAD' ? head : { status: 200, body: { kind: 'json', value: { label: '雪' } } });
    }
    expect(requests.map(lines => [lines[0], lines.find(line => line.startsWith('accept-encoding:'))])).toEqual([
      ['head /api/v1/app/settings http/1.1', 'accept-encoding: gzip'],
      ['head /api/v1/app/settings http/1.1', 'accept-encoding: identity'],
      ['get /api/v1/app/settings http/1.1', 'accept-encoding: identity'],
    ]);
    expect(requests.every(lines => lines.includes('authorization: bearer session-token'))).toBe(true);
  } finally {
    await new Promise<void>(resolve => probe.close(() => resolve()));
  }
});

test('captures details once the selected chat has repaired metadata in the public list', async () => {
  const requests: string[] = [];
  const chatId = '1000000000000001';
  const timestamp = '2026-01-03T12:00:00.000Z';
  const probe = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      const path = new URL(request.url).pathname;
      requests.push(path);
      if (path === '/api/v1/chats') {
        return Response.json({ sessions: [
          { id: chatId, activity: { lastActivityAt: requests.length === 1 ? null : timestamp } },
          { id: '1000000000000002', activity: { lastActivityAt: timestamp } },
        ] });
      }
      return Response.json({ chatId, createdAt: timestamp, agentSessionId: 'unexpected-session' });
    },
  });
  try {
    const origin = `http://127.0.0.1:${probe.port}`;
    const target = { ...server, port: String(probe.port), origin, baseUrl: origin };
    const step: ScenarioStep = { name: 'chat-details', http: {
      method: 'GET', path: `/api/v1/chats/details?chatId=${chatId}`, waitForChatMetadata: true,
    } };
    const result = await captureStep(target, step, resolvePlaceholders(target, step, new Map(), new Date()));
    expect(requests).toEqual(['/api/v1/chats', '/api/v1/chats', '/api/v1/chats/details']);
    expect(result).toMatchObject({ status: 200, body: { kind: 'json', value: {
      chatId, createdAt: timestamp, agentSessionId: 'unexpected-session',
    } } });
  } finally {
    probe.stop(true);
  }
});

test('captures queue state only after the addressed entry fails', async () => {
  const pauses = [null, { kind: 'queued-turn-failed', entryId: 'other' },
    { kind: 'queued-turn-failed', entryId: 'expected' }];
  let reads = 0;
  const probe = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch() {
      return Response.json({ control: { queue: { pause: pauses[reads++] } } });
    },
  });
  try {
    const origin = `http://127.0.0.1:${probe.port}`;
    const target = { ...server, port: String(probe.port), origin, baseUrl: origin };
    const step: ScenarioStep = { name: 'failed-queue-entry', http: {
      method: 'GET', path: '/api/v1/chats/queue?chatId=1000000000000001', waitForQueueFailure: 'expected',
    } };
    const result = await captureStep(target, step, resolvePlaceholders(target, step, new Map(), new Date()));
    expect(reads).toBe(3);
    expect(result).toMatchObject({ body: { kind: 'json', value: { control: { queue: { pause: pauses[2] } } } } });
  } finally {
    probe.stop(true);
  }
});

test('malformed JSON traps keep the configured raw content-type fields without adding another', () => {
  const rawHeaders: [string, string][] = [['Content-Type', 'application/json'], ['content-type', 'text/plain']];
  const steps = expandTraps({
    name: 'fixture', description: '', traps: true,
    steps: [{ name: 'write', http: { method: 'POST', json: {}, rawHeaders } }],
  });
  const http = steps.find((step) => step.name === 'write~malformed-json')?.http;
  expect(http?.rawHeaders).toEqual(rawHeaders);
  expect(http?.headers).toBeUndefined();
});

async function captureWireReply(method: string, reply: string | ((socket: Socket) => void), address = '127.0.0.1'): Promise<Json> {
  const probe = createServer((socket) => {
    socket.once('data', () => typeof reply === 'string' ? socket.end(reply) : reply(socket));
  });
  probe.listen(0, '127.0.0.1');
  await once(probe, 'listening');
  try {
    const port = String((probe.address() as AddressInfo).port);
    const origin = `http://${address}:${port}`;
    const target = { ...server, port, origin, baseUrl: origin };
    const step: ScenarioStep = { name: 'framing', http: { method, path: '/sample', auth: 'none' } };
    return normalizeCapture(await captureStep(target, step, resolvePlaceholders(target, step, new Map(), new Date())), target);
  } finally {
    await new Promise<void>((resolve) => probe.close(() => resolve()));
  }
}

function framingDifference(expected: Json, capture: Json) {
  const golden = { scenario: 'wire', cases: [{ name: 'framing', expected, noise: [] }] };
  return compareScenario(golden, [{ name: 'framing', capture }], 'wire').cases[0]!.difference;
}

function http(method: string, status: number, headers: Record<string, string>, body: Json = { kind: 'empty' }): Json {
  return { request: { method, path: '/sample', auth: 'none' }, status, headers, body };
}

test('HEAD keeps recorded representation headers exact and rejects bytes after the response head', async () => {
  const expected = http('HEAD', 200, { 'content-type': 'text/plain', 'content-length': '15' });
  const start = 'HTTP/1.1 200 OK\r\nConnection: close\r\n';
  const capture = (type: string, length: number) => captureWireReply('HEAD', `${start}Content-Type: ${type}\r\nContent-Length: ${length}\r\n\r\n`);
  expect(framingDifference(expected, await capture('text/plain', 15))).toBeNull();
  expect(framingDifference(expected, await capture('text/plain', 1))?.path).toBe('$.headers["content-length"]');
  expect(framingDifference(expected, await capture('application/json', 15))?.path).toBe('$.headers["content-type"]');
  expect(framingDifference(expected, await captureWireReply('HEAD', `${start}\r\n`))?.path).toBe('$.headers["content-length"]');
  await expect(captureWireReply('HEAD', `${start}Content-Length: 3\r\n\r\nbad`)).rejects.toThrow('HEAD response carried bytes');
  await expect(captureWireReply('HEAD', `${start}Content-Length: x\r\n\r\n`)).rejects.toThrow('invalid Content-Length');
  await expect(captureWireReply('HEAD', `${start}Content-Type: invalid\r\n\r\n`)).rejects.toThrow('invalid Content-Type');
});

test.each(['HTTP/1.1 200 OK\r\nContent-Ty', 'HTTP/1.1 103 Early Hints\r\n\r\n'])('HEAD treats premature EOF as invalid framing (%j)', async (reply) => {
  await expect(captureWireReply('HEAD', reply)).rejects.toBeInstanceOf(InvalidHttpFraming);
});

test('HEAD rejects body bytes delivered in a later read', async () => {
  const readHead = Promise.withResolvers<void>();
  const original = Socket.prototype[Symbol.asyncIterator];
  const read = spyOn(Socket.prototype, Symbol.asyncIterator).mockImplementation(async function* (this: Socket) {
    let received = '';
    const source = original.call(this);
    for await (const chunk of { [Symbol.asyncIterator]: () => source }) {
      received += chunk.toString();
      yield chunk;
      if (received.includes('\r\n\r\n')) readHead.resolve();
    }
    return undefined;
  });
  try {
    await expect(captureWireReply('HEAD', (socket) => {
      socket.write('HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n');
      void readHead.promise.then(() => socket.end('late body'));
    })).rejects.toThrow('HEAD response carried bytes');
  } finally {
    read.mockRestore();
  }
});

test('HEAD rejects conflicting Transfer-Encoding and Content-Length, but allows transfer metadata alone', async () => {
  const start = 'HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n';
  expect(framingDifference(http('HEAD', 200, {}), await captureWireReply('HEAD', `${start}\r\n`))).toBeNull();
  await expect(captureWireReply('HEAD', `${start}Content-Length: 20\r\n\r\n`)).rejects.toThrow('both Transfer-Encoding and Content-Length');
  expect(() => framingDifference(http('HEAD', 200, {}), http('HEAD', 200, {
    'content-length': '20', 'transfer-encoding': 'chunked',
  }))).toThrow('both Transfer-Encoding and Content-Length');
});

test('HEAD does not compare an encoder-dependent compressed length', async () => {
  const start = 'HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Encoding: gzip\r\n';
  const original = await captureWireReply('HEAD', `${start}Content-Length: 42\r\n\r\n`);
  const other = await captureWireReply('HEAD', `${start}Content-Length: 45\r\n\r\n`);
  expect(framingDifference(original, other)).toBeNull();
});

test('HEAD dials an IPv6 literal without brackets', async () => {
  const reply = 'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n';
  // The mapped address reaches the same IPv4 loopback listener.
  expect(framingDifference(http('HEAD', 200, {}), await captureWireReply('HEAD', reply, '[::ffff:127.0.0.1]'))).toBeNull();
});

test('206 compares the exact range bytes, Content-Range and Content-Type but not a valid optional length', async () => {
  const original = '{ "x": 1 }';
  const headers = { 'content-type': 'application/json', 'content-range': 'bytes 0-9/20' };
  // Checked-in partial responses use text; new captures keep the unparsed bytes.
  const expected = http('GET', 206, { ...headers, 'content-length': '10' }, { kind: 'text', value: original });
  const get = (body: string, range = 'bytes 0-9/20', contentType = 'application/json', length = '') => captureWireReply('GET',
    `HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Type: ${contentType}\r\nContent-Range: ${range}\r\n${length}\r\n${body}`);
  expect(framingDifference(expected, await get(original))).toBeNull();
  expect(framingDifference(expected, await get(original, undefined, undefined, 'Content-Length: 10\r\n'))).toBeNull();
  expect(framingDifference(expected, await get('{"x":  1 }'))?.path).toBe('$.body.sha256');
  expect(framingDifference(expected, await get(original, 'bytes 1-10/20'))?.path).toBe('$.headers["content-range"]');
  expect(framingDifference(expected, await get(original, undefined, 'text/plain'))?.path).toBe('$.headers["content-type"]');
  await expect(get(original, 'bytes 0-8/20')).rejects.toThrow('Content-Range does not describe');
  expect(() => validateRange('bytes 0-9/20', 10, '9')).toThrow('Content-Length does not match');
});

test('multipart GET 206 keeps its ordinary framing without requiring a top-level Content-Range', async () => {
  const type = 'multipart/byteranges; boundary=slice';
  const body = '--slice\r\nContent-Range: bytes 0-0/3\r\n\r\nx\r\n--slice--\r\n';
  const start = `HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Type: ${type}\r\n`;
  const expected = http('GET', 206, { 'content-type': type, 'content-length': String(body.length) }, byteBody(Buffer.from(body)));
  expect(framingDifference(expected, await captureWireReply('GET', `${start}Content-Length: ${body.length}\r\n\r\n${body}`))).toBeNull();
  expect(framingDifference(expected, await captureWireReply('GET', `${start}\r\n${body}`))?.path).toBe('$.headers["content-length"]');
});

test('empty 431 equates absent length with literal zero, and unlisted responses stay strict', () => {
  expect(framingDifference(http('GET', 431, {}), http('GET', 431, { 'content-length': '0' }))).toBeNull();
  expect(framingDifference(http('GET', 431, {}), http('GET', 431, { 'content-length': '00' }))?.path).toBe('$.headers["content-length"]');
  expect(() => framingDifference(http('GET', 431, {}), http('GET', 431, { 'content-length': '1' }))).toThrow('Content-Length does not match');
  expect(framingDifference(http('GET', 431, {}), http('GET', 430, {}))?.path).toBe('$.status');
  expect(framingDifference(http('GET', 431, {}), http('GET', 431, {}, { kind: 'bytes', length: 1, sha256: sha256('x') }))?.path).toBe('$.body.kind');
  expect(framingDifference(http('GET', 431, {}), http('GET', 431, { 'content-type': 'text/html' }))?.path).toBe('$.headers["content-type"]');
  expect(framingDifference(http('GET', 200, {}), http('GET', 200, { 'content-length': '0' }))?.path).toBe('$.headers["content-length"]');
  expect(framingDifference(http('POST', 206, {}), http('POST', 206, { 'content-length': '0' }))?.path).toBe('$.headers["content-length"]');
  const wildcardStatus = { request: { method: 'GET', path: '/sample', auth: 'none' }, status: '[..]', headers: {}, body: { kind: 'empty' } };
  expect(framingDifference(wildcardStatus, http('GET', 431, { 'content-length': '0' }))?.path)
    .toBe('$.headers["content-length"]');
});

test('HEAD does not relax Content-Type on a 431 or 206', async () => {
  const head431 = 'HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n';
  expect(framingDifference(http('HEAD', 431, {}), await captureWireReply('HEAD', `${head431}Content-Type: text/plain\r\n\r\n`))?.path)
    .toBe('$.headers["content-type"]');

  const headers = { 'content-type': 'text/plain', 'content-range': 'bytes 0-9/20', 'content-length': '10' };
  const head206 = 'HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Range: bytes 0-9/20\r\n';
  expect(framingDifference(http('HEAD', 206, headers), await captureWireReply('HEAD', `${head206}Content-Type: text/plain\r\nContent-Length: 10\r\n\r\n`))).toBeNull();
  expect(framingDifference(http('HEAD', 206, headers), await captureWireReply('HEAD', `${head206}Content-Type: application/json\r\nContent-Length: 10\r\n\r\n`))?.path)
    .toBe('$.headers["content-type"]');
  expect(framingDifference(http('HEAD', 206, headers), await captureWireReply('HEAD', `${head206}Content-Type: text/plain\r\nContent-Length: 9\r\n\r\n`))?.path)
    .toBe('$.headers["content-length"]');
});

test('HEAD 431 compares representation length without mistaking it for payload length', async () => {
  const start = 'HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n';
  const seven = await captureWireReply('HEAD', `${start}Content-Length: 7\r\n\r\n`);
  const zero = await captureWireReply('HEAD', `${start}Content-Length: 0\r\n\r\n`);
  const unknown = await captureWireReply('HEAD', `${start}\r\n`);
  const length = '$.headers["content-length"]';
  expect(framingDifference(http('HEAD', 431, { 'content-length': '7' }), seven)).toBeNull();
  expect(framingDifference(seven, zero)).toMatchObject({ path: length, kind: 'value' });
  expect(framingDifference(unknown, zero)).toMatchObject({ path: length, kind: 'extra' });
});

test('431 capture rejects duplicate length and conflicting transfer framing', async () => {
  const start = 'HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n';
  await expect(captureWireReply('GET', `${start}Content-Length: 0\r\nContent-Length: 0\r\n\r\n`)).rejects.toThrow('invalid Content-Length');
  await expect(captureWireReply('GET', `${start}Content-Length: 99\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n`))
    .rejects.toThrow('both Transfer-Encoding and Content-Length');
  const body = byteBody(Buffer.from('x'));
  expect(framingDifference(http('GET', 431, { 'content-length': '1' }, body), await captureWireReply('GET', `${start}Content-Length: 1\r\n\r\nx`))).toBeNull();
  expect(framingDifference(http('GET', 431, {}, body), http('GET', 431, { 'content-length': '1' }, body))?.path).toBe('$.headers["content-length"]');
  expect(() => framingDifference(http('GET', 431, {}, body), http('GET', 431, { 'content-length': '0' }, body)))
    .toThrow('Content-Length does not match');
});

test.each(['GET', 'HEAD'])('431 replay validates %s length against its framing rules', (method) => {
  const original = http(method, 431, {});
  for (const value of ['-1', '0, 0', '0, 1']) {
    expect(() => framingDifference(original, http(method, 431, { 'content-length': value }))).toThrow('invalid Content-Length');
  }
  const withLength = http(method, 431, { 'content-length': '99' });
  if (method === 'GET') expect(() => framingDifference(original, withLength)).toThrow('Content-Length does not match');
  else expect(framingDifference(original, withLength)).toMatchObject({ path: '$.headers["content-length"]', kind: 'extra' });
  expect(() => framingDifference(original, http(method, 431, { 'content-length': '0', 'transfer-encoding': 'chunked' })))
    .toThrow('both Transfer-Encoding and Content-Length');
});

test('recording drops only framing noise and refuses to wildcard a required HTTP field', () => {
  const scenario = { name: 'wire', description: '', steps: [] };
  const record = (first: Json, second: Json) => mergeRuns(scenario,
    [{ name: 'framing', capture: first }], [{ name: 'framing', capture: second }]);
  expect(() => record(http('HEAD', 200, { 'content-length': '10' }), http('HEAD', 200, {}))).toThrow('HTTP framing contract differs');
  const range = { 'content-range': 'bytes 0-0/2', 'content-type': 'text/plain' };
  expect(() => record(http('GET', 206, range, byteBody(Buffer.from('a'))), http('GET', 206, range, byteBody(Buffer.from('b')))))
    .toThrow('HTTP framing contract differs');
  expect(() => record(http('GET', 431, {}), http('GET', 430, {}))).toThrow('HTTP framing contract differs');
  expect(() => framingDifference(http('GET', 206, range, { kind: 'text', value: '[..]' }), http('GET', 206, range, byteBody(Buffer.from('a')))))
    .toThrow('Expected exact 206 response bytes');
});

function large(value: string): Capture {
  return { request: { method: 'GET', path: '/large', auth: 'token' }, status: 200, headers: {}, body: { kind: 'large-text', value } };
}

describe('textOrBytes', () => {
  test('records a JSON body, a text body, an empty body, and a binary body', () => {
    expect(textOrBytes(new TextEncoder().encode('{"a":1}'), 'application/json;charset=utf-8')).toEqual({ kind: 'json', value: { a: 1 } });
    expect(textOrBytes(new TextEncoder().encode('{"unterminated'), 'application/json')).toEqual({ kind: 'text', value: '{"unterminated' });
    expect(textOrBytes(new TextEncoder().encode('<html>'), 'text/html;charset=utf-8')).toEqual({ kind: 'text', value: '<html>' });
    expect(textOrBytes(new Uint8Array(0), 'text/plain')).toEqual({ kind: 'empty' });
    const binary = Uint8Array.from([0, 255, 1, 254]);
    expect(textOrBytes(binary, 'image/png')).toEqual({ kind: 'bytes', sha256: sha256(binary), length: 4 });
  });

  test('keeps a textual body over 64 KB whole until it is normalized', () => {
    const small = 'x'.repeat(64 * 1024);
    expect(textOrBytes(new TextEncoder().encode(small), 'text/plain')).toEqual({ kind: 'text', value: small });
    const big = `${small}x`;
    expect(textOrBytes(new TextEncoder().encode(big), 'application/json')).toEqual({ kind: 'large-text', value: big });
  });

  test('digests text that is not valid UTF-8 as the bytes it is', () => {
    const bytes = Uint8Array.from([0x7b, 0xff, 0xfe, 0x7d]);
    expect(textOrBytes(bytes, 'text/plain')).toEqual({ kind: 'bytes', sha256: sha256(bytes), length: 4 });
  });
});

describe('normalizeCapture of a body too large to record', () => {
  test('keeps the digest and the byte length of the normalized text', () => {
    const value = JSON.stringify({ configDir: '/tmp/garcon-parity-1/config', at: '2026-11-27T10:04:31.123Z', text: 'x'.repeat(70_000) });
    const normalized = JSON.stringify({ configDir: '{{configDir}}', at: '{{timestamp}}', text: 'x'.repeat(70_000) });
    const recorded = normalizeCapture(large(value), server) as { body: Json; headers: Json; request: Json; status: Json };
    expect(recorded).toEqual({
      request: { method: 'GET', path: '/large', auth: 'token' },
      status: 200,
      headers: {},
      body: { kind: 'text-digest', sha256: sha256(normalized), length: Buffer.byteLength(normalized) },
    });
    // The digest is of the normalized text, not of the body as sent.
    expect(sha256(value)).not.toBe(sha256(normalized));
  });

  test('gives the same digest for two server starts whose body differs only in what belongs to the start', () => {
    const body = (root: string, port: string, at: string) => JSON.stringify({ home: `${root}/home`, url: `http://127.0.0.1:${port}/x`, at, text: 'y'.repeat(70_000) });
    const first = normalizeCapture(large(body('/tmp/garcon-parity-1', '4100', '2026-11-27T10:04:31.123Z')), server) as { body: Json };
    const other: StartedServer = {
      ...server,
      origin: 'http://127.0.0.1:5300',
      baseUrl: 'http://127.0.0.1:5300',
      port: '5300',
      dirs: { ...server.dirs, root: '/tmp/garcon-parity-2', homeDir: '/tmp/garcon-parity-2/home' },
    };
    const second = normalizeCapture(large(body('/tmp/garcon-parity-2', '5300', '2026-11-27T10:09:02.001Z')), other) as { body: Json };
    expect(second).toEqual(first);
  });

  test('tells two bodies apart that differ beyond what belongs to the start', () => {
    const one = normalizeCapture(large(`{"text":"${'y'.repeat(70_000)}"}`), server) as { body: Json };
    const other = normalizeCapture(large(`{"text":"${'z'.repeat(70_000)}"}`), server) as { body: Json };
    expect(other).not.toEqual(one);
  });
});
