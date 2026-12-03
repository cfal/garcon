const repo = process.argv[2];
if (!repo) throw new Error('Expected a disposable bare Git repository');
const endpoint = `/${crypto.randomUUID()}`;
const server = Bun.serve({
  hostname: '0.0.0.0',
  port: 0,
  async fetch(request) {
    const pathname = new URL(request.url).pathname;
    if (pathname === `${endpoint}/unavailable/info/refs`) {
      return new Response(null, { status: 503 });
    }
    if (pathname === `${endpoint}/info/refs`) {
      const refs = Bun.spawnSync(['git', 'receive-pack', '--stateless-rpc', '--advertise-refs', repo]);
      if (refs.exitCode !== 0) return new Response(null, { status: 500 });
      return new Response(Buffer.concat([Buffer.from('001f# service=git-receive-pack\n0000'), refs.stdout]), {
        headers: { 'Content-Type': 'application/x-git-receive-pack-advertisement' },
      });
    }
    if (pathname === `${endpoint}/git-receive-pack` && request.method === 'POST') {
      const stdin = new Uint8Array(await request.arrayBuffer());
      const received = Bun.spawnSync(['git', 'receive-pack', '--stateless-rpc', repo], { stdin });
      if (received.exitCode !== 0) return new Response(null, { status: 500 });
      return new Response('not a Git packet', {
        headers: { 'Content-Type': 'application/x-git-receive-pack-result' },
      });
    }
    return new Response(null, { status: 404 });
  },
});
console.log(`http://127.0.0.1:${server.port}${endpoint}`);
await new Response(Bun.stdin.stream()).text();
await server.stop(true);
