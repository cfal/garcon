import { once } from 'node:events';
import { connect, createServer, type Socket } from 'node:net';
import type { ProviderEditorSnapshot } from '../../contract/api-providers.js';
import type { IntegrationFixture } from './integration-fixture.js';

export async function profileRevision({ client }: IntegrationFixture, id: string) {
  const { providers } = await client.get<ProviderEditorSnapshot>('/api/v1/api-providers');
  return providers.find(provider => provider.id === id)!.revision;
}

export async function recordingProxy() {
  const calls: { line: string; authorization?: string }[] = [];
  let origin = '';
  const sockets = new Set<Socket>();
  const server = createServer(socket => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => socket.destroy());
    let buffer = Buffer.alloc(0);
    socket.on('data', readHeaders);
    function readHeaders(chunk: Buffer) {
      buffer = Buffer.concat([buffer, chunk]);
      const end = buffer.indexOf('\r\n\r\n');
      if (end < 0) return;
      socket.off('data', readHeaders);
      const [line, ...headers] = buffer.toString('latin1', 0, end).split('\r\n');
      const authorization = headers.find(header => /^authorization:/i.test(header))?.split(': ')[1];
      calls.push({ line, authorization });
      const [method, url, version] = line.split(' ');
      if (!origin || !url.startsWith(`${origin}/v1/`)) {
        socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n');
        return;
      }
      if (method === 'GET') {
        socket.end('HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{"data":[{"id":"integration-echo"}]}');
        return;
      }
      const upstream = connect(Number(new URL(origin).port), '127.0.0.1');
      upstream.on('error', () => socket.destroy());
      socket.on('close', () => upstream.destroy());
      upstream.write([
        `${method} ${url.slice(origin.length)} ${version}`,
        ...headers.filter(header => !/^connection:/i.test(header)),
        'Connection: close', '', '',
      ].join('\r\n'));
      upstream.write(buffer.subarray(end + 4));
      socket.pipe(upstream).pipe(socket);
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing proxy port');
  const httpProxy = `http://127.0.0.1:${address.port}`;
  return {
    calls, httpProxy,
    policy: { mode: 'custom', httpProxy, noProxy: '' } as const,
    allow(url: string) { origin = url; },
    close() { server.close(); for (const socket of sockets) socket.destroy(); },
  };
}
