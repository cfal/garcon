import { createHash } from 'node:crypto';
import { isDeepStrictEqual, MIMEType } from 'node:util';
import { isObject, wildcardPaths, type Json } from './wildcard.js';

export class InvalidHttpFraming extends Error {}

export function httpFraming(method: string, status: number, mediaType: string | null) {
  if (status === 431) return '431';
  if (status === 206 && method === 'GET' && mediaType?.split(';', 1)[0]?.trim().toLowerCase() !== 'multipart/byteranges') {
    return 'range';
  }
  if (method === 'HEAD') return 'head';
  return null;
}

export function byteBody(bytes: Uint8Array) {
  return { kind: 'bytes' as const, sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
}

export function validateBodyLength(length: number | bigint | null, advertised: string | null, transferEncoding: string | null): void {
  if (advertised === null) return;
  if (transferEncoding !== null) throw new InvalidHttpFraming('response has both Transfer-Encoding and Content-Length');
  if (!/^\d+$/.test(advertised)) throw new InvalidHttpFraming(`invalid Content-Length: ${advertised}`);
  if (length !== null && BigInt(advertised) !== BigInt(length)) {
    throw new InvalidHttpFraming(`Content-Length does not match the ${length}-byte payload: ${advertised}`);
  }
}

export function validateHeadHeaders(headers: Pick<Headers, 'get'>): void {
  // HEAD may advertise the GET representation's length or transfer coding,
  // but RFC 9112 forbids sending both fields in one message.
  validateBodyLength(null, headers.get('content-length'), headers.get('transfer-encoding'));
  const type = headers.get('content-type');
  if (type !== null) {
    try { new MIMEType(type); } catch { throw new InvalidHttpFraming(`invalid Content-Type: ${type}`); }
  }
}

export function validateRange(range: string | null, length: number,
  advertised: string | null, transferEncoding: string | null = null): void {
  const fields = /^bytes (\d+)-(\d+)\/(\d+|\*)$/i.exec(range ?? '');
  if (!fields) throw new InvalidHttpFraming('206 response is missing a valid Content-Range');
  const first = BigInt(fields[1]!);
  const last = BigInt(fields[2]!);
  const total = fields[3]!;
  const sliceLength = last - first + 1n;
  if (last < first || (total !== '*' && last >= BigInt(total)) || sliceLength !== BigInt(length)) {
    throw new InvalidHttpFraming(`Content-Range does not describe a valid response slice: ${range}`);
  }
  validateBodyLength(sliceLength, advertised, transferEncoding);
}

function framingCase(value: Json) {
  if (!isObject(value) || !isObject(value.request) || typeof value.request.method !== 'string'
    || typeof value.status !== 'number') return null;
  const type = isObject(value.headers) ? value.headers['content-type'] : undefined;
  const kind = httpFraming(value.request.method, value.status, typeof type === 'string' ? type : null);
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
  if (framed.method === 'HEAD' && body.kind !== 'empty') throw new Error('Recorded HEAD response is not empty');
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
  const header = (name: string) => {
    const value = headers[name];
    if (value === undefined) return null;
    if (typeof value !== 'string') throw new InvalidHttpFraming(`invalid ${name} field`);
    return value;
  };
  const advertised = header('content-length');
  const transferEncoding = header('transfer-encoding');
  const { body } = framed;
  if (framed.method === 'HEAD') validateHeadHeaders({ get: header });
  const type = header('content-type');
  if (type !== null && wildcardPaths(type).length > 0) throw new Error(`Expected exact ${framed.status} Content-Type`);
  if (framed.kind !== 'head') {
    let length = 0;
    if (framed.method !== 'HEAD' && (framed.kind === 'range' || body.kind !== 'empty')) {
      if (body.kind !== 'bytes' || typeof body.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(body.sha256)
        || typeof body.length !== 'number' || !Number.isSafeInteger(body.length) || body.length <= 0) {
        throw new Error(`Expected exact ${framed.status} response bytes`);
      }
      length = body.length;
    }
    if (framed.kind === 'range') {
      validateRange(header('content-range'), length, advertised, transferEncoding);
      delete headers['content-length'];
    } else {
      validateBodyLength(length, advertised, transferEncoding);
      if (body.kind === 'empty' && advertised === '0') delete headers['content-length'];
    }
  }
  return { ...value, headers, body };
}

export function replayHttpFraming(expected: Json, actual: Json): [Json, Json] {
  const recorded = framingCase(expected);
  const received = framingCase(actual);
  // A status wildcard or a different method/status cannot select a relaxation.
  if (!recorded || !received || recorded.kind !== received.kind
    || recorded.method !== received.method || recorded.status !== received.status) {
    return [expected, actual];
  }
  return [readHttpFraming(expected), projectHttpFraming(actual)];
}

function requiredFields(value: NonNullable<ReturnType<typeof framingCase>>) {
  const { kind, method, status, body, headers } = value;
  return { method, status, body, type: headers['content-type'],
    ...(kind === 'range' ? { range: headers['content-range'] } : { length: headers['content-length'] }),
  };
}

export function requireStableHttpFraming(first: Json, second: Json, name: string): void {
  const left = framingCase(first);
  const right = framingCase(second);
  if (!left && !right) return;
  if (!left || !right || !isDeepStrictEqual(requiredFields(left), requiredFields(right))) {
    throw new Error(`${name}: HTTP framing contract differs between recording runs`);
  }
}
