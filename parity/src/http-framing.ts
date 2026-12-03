import { createHash } from 'node:crypto';
import { isDeepStrictEqual, MIMEType } from 'node:util';
import { isObject, wildcardPaths, type Json } from './wildcard.js';

export class InvalidHttpFraming extends Error {}

export function httpFraming(method: string, status: number) {
  if (method === 'HEAD') return 'head';
  if (method === 'GET' && status === 206) return 'range';
  if (status === 431) return '431';
  return null;
}

export function byteBody(bytes: Uint8Array) {
  return { kind: 'bytes' as const, sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
}

function contentLength(value: string): bigint {
  if (!/^\d+$/.test(value)) throw new InvalidHttpFraming(`invalid Content-Length: ${value}`);
  return BigInt(value);
}

export function validateHeadHeaders(headers: Headers): void {
  const length = headers.get('content-length');
  if (length !== null) contentLength(length);
  const type = headers.get('content-type');
  if (type !== null) {
    try { new MIMEType(type); } catch { throw new InvalidHttpFraming(`invalid Content-Type: ${type}`); }
  }
}

export function validateRange(range: string | null, length: number, advertised: string | null): void {
  const fields = /^bytes (\d+)-(\d+)\/(\d+|\*)$/i.exec(range ?? '');
  if (!fields) throw new InvalidHttpFraming('206 response is missing a valid Content-Range');
  const first = BigInt(fields[1]!);
  const last = BigInt(fields[2]!);
  const total = fields[3]!;
  if (last < first || (total !== '*' && last >= BigInt(total)) || last - first + 1n !== BigInt(length)) {
    throw new InvalidHttpFraming(`Content-Range does not describe the ${length}-byte response: ${range}`);
  }
  if (advertised !== null && contentLength(advertised) !== BigInt(length)) {
    throw new InvalidHttpFraming(`Content-Length does not match the ${length}-byte range: ${advertised}`);
  }
}

function framingCase(value: Json) {
  if (!isObject(value) || !isObject(value.request) || typeof value.request.method !== 'string'
    || typeof value.status !== 'number') return null;
  const kind = httpFraming(value.request.method, value.status);
  if (!kind) return null;
  if (!isObject(value.headers) || !isObject(value.body)) throw new Error('Expected recorded HTTP headers and body');
  return { kind, method: value.request.method, status: value.status, headers: value.headers, body: value.body };
}

// The checked-in ranges predate byte capture. Only exact, lossless text can
// stand in for a recorded byte slice, never a new capture.
function readHttpFraming(value: Json): Json {
  const framed = framingCase(value);
  if (!framed || !isObject(value)) return value;
  const { body } = framed;
  if (framed.kind === 'head' && body.kind !== 'empty') throw new Error('Recorded HEAD response is not empty');
  if (framed.kind === 'range' && framed.headers['content-encoding'] === undefined
    && body.kind === 'text' && typeof body.value === 'string'
    && body.value.isWellFormed() && !body.value.includes('{{') && wildcardPaths(body.value).length === 0) {
    return projectHttpFraming({ ...value, body: byteBody(Buffer.from(body.value, 'utf8')) });
  }
  return projectHttpFraming(value);
}

export function projectHttpFraming(value: Json): Json {
  const framed = framingCase(value);
  if (!framed || !isObject(value)) return value;
  const headers = { ...framed.headers };
  const advertised = headers['content-length'];
  delete headers['content-length'];
  if (framed.kind === 'head') delete headers['content-type'];
  const { body } = framed;
  if (framed.kind === 'range' || (framed.kind === '431' && body.kind !== 'empty')) {
    if (body.kind !== 'bytes' || typeof body.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(body.sha256)
      || typeof body.length !== 'number' || !Number.isSafeInteger(body.length) || body.length <= 0) {
      throw new Error(`Expected exact ${framed.kind === 'range' ? '206' : '431'} response bytes`);
    }
    if (framed.kind === 'range') {
      const range = headers['content-range'];
      const type = headers['content-type'];
      if (type !== undefined && (typeof type !== 'string' || wildcardPaths(type).length > 0)) {
        throw new Error('Expected exact 206 Content-Type');
      }
      if (advertised !== undefined && typeof advertised !== 'string') throw new Error('invalid 206 Content-Length');
      validateRange(typeof range === 'string' ? range : null, body.length, typeof advertised === 'string' ? advertised : null);
    }
  }
  return { ...value, headers, body };
}

export function replayHttpFraming(expected: Json, actual: Json): [Json, Json] {
  const recorded = framingCase(expected);
  const received = framingCase(actual);
  // A status wildcard or a different method/status cannot select a relaxation.
  if (!recorded || !received || recorded.method !== received.method || recorded.status !== received.status) {
    return [expected, actual];
  }
  return [readHttpFraming(expected), projectHttpFraming(actual)];
}

function requiredFields(value: NonNullable<ReturnType<typeof framingCase>>) {
  const { kind, method, status, body, headers } = value;
  return { method, status, body, ...(kind === 'range' ? {
    range: headers['content-range'], type: headers['content-type'],
  } : {}) };
}

export function requireStableHttpFraming(first: Json, second: Json, name: string): void {
  const left = framingCase(first);
  const right = framingCase(second);
  if (!left && !right) return;
  if (!left || !right || !isDeepStrictEqual(requiredFields(left), requiredFields(right))) {
    throw new Error(`${name}: HTTP framing contract differs between recording runs`);
  }
}
