// An HTTP proxy that only counts the connections it receives and refuses
// each one, for checking that a client never routes a request through it.
export interface RecordingProxy {
  readonly url: string;
  connections(): number;
  stop(): void;
}

export function startRecordingProxy(): RecordingProxy {
  let connections = 0;
  const listener = Bun.listen({
    hostname: '127.0.0.1',
    port: 0,
    socket: {
      open(socket) {
        connections += 1;
        socket.write('HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n');
        socket.end();
      },
      data() {},
    },
  });
  return {
    url: `http://127.0.0.1:${listener.port}`,
    connections: () => connections,
    stop: () => listener.stop(true),
  };
}

// Every proxy variable in both spellings points at `url`, and NO_PROXY excludes nothing.
export function proxyEnvironment(url: string): Record<string, string> {
  return {
    HTTP_PROXY: url, http_proxy: url,
    HTTPS_PROXY: url, https_proxy: url,
    ALL_PROXY: url, all_proxy: url,
    NO_PROXY: '', no_proxy: '',
  };
}
