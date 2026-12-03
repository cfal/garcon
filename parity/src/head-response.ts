import { maxHeaderSize, validateHeaderName, validateHeaderValue } from 'node:http';
import { createConnection } from 'node:net';
import { InvalidHttpFraming } from './http-framing.js';

function parseHead(bytes: Buffer) {
  const [line, ...fields] = bytes.toString('latin1').split('\r\n');
  const match = /^HTTP\/1\.[01] ([1-5]\d\d)(?: .*)?$/.exec(line!);
  if (!match) throw new InvalidHttpFraming('invalid HTTP status line for HEAD');
  const headers = new Headers();
  for (const field of fields) {
    const colon = field.indexOf(':');
    if (colon <= 0) throw new InvalidHttpFraming('invalid HTTP header line for HEAD');
    const name = field.slice(0, colon);
    const value = field.slice(colon + 1);
    try {
      validateHeaderName(name);
      validateHeaderValue(name, value);
    } catch (error) {
      throw new InvalidHttpFraming('invalid HTTP header line for HEAD', { cause: error });
    }
    if (name.toLowerCase() === 'content-type' && headers.has(name)) throw new InvalidHttpFraming('invalid Content-Type: multiple fields');
    headers.append(name, value);
  }
  return { status: Number(match[1]), headers };
}

// HTTP clients discard HEAD bodies before returning a response. A fresh,
// closing connection witnesses the wire, but not keep-alive behavior.
export async function captureHeadResponse(url: URL, headers: readonly (readonly [string, string])[], signal: AbortSignal) {
  if (url.protocol !== 'http:') throw new InvalidHttpFraming('HEAD capture requires the HTTP/1.1 listener');
  const request = [`HEAD ${url.pathname}${url.search} HTTP/1.1`, ...headers.map(([name, value]) => `${name}: ${value}`), '', ''].join('\r\n');
  const host = url.hostname.startsWith('[') ? url.hostname.slice(1, -1) : url.hostname;
  const socket = createConnection({ host, port: Number(url.port || 80), signal });
  try {
    socket.write(request, 'latin1');
    let response: ReturnType<typeof parseHead> | undefined;
    let pending = Buffer.alloc(0);
    for await (const chunk of socket) {
      if (response) throw new InvalidHttpFraming('HEAD response carried bytes after its headers');
      pending = Buffer.concat([pending, chunk]);
      for (;;) {
        const end = pending.indexOf('\r\n\r\n');
        if ((end < 0 ? pending.length : end) > maxHeaderSize) throw new InvalidHttpFraming('HEAD response headers exceed the capture limit');
        if (end < 0) break;
        const head = parseHead(pending.subarray(0, end));
        pending = pending.subarray(end + 4);
        if (head.status === 101) throw new InvalidHttpFraming('HEAD response unexpectedly upgraded the connection');
        if (head.status < 200) continue;
        if (pending.length > 0) throw new InvalidHttpFraming('HEAD response carried bytes after its headers');
        response = head;
        break;
      }
    }
    if (!response) throw new InvalidHttpFraming('HEAD response closed before its final headers');
    return { ...response, bytes: new Uint8Array() };
  } catch (error) {
    if (error instanceof InvalidHttpFraming) throw error;
    const reason = error instanceof Error ? error.message : String(error);
    throw new InvalidHttpFraming(`HEAD response was not fully observed: ${reason}`, { cause: error });
  } finally {
    socket.destroy();
  }
}
