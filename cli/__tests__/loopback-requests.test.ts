import { join } from 'node:path';
import { describe, expect, test } from 'bun:test';
import { cliRequestInit, isLoopbackRequestHost } from '../loopback-requests.js';

const hostname = (url: string) => new URL(url).hostname;

describe('CLI loopback requests', () => {
  test.each([
    'http://localhost:8080/api',
    'https://LocalHost./api',
    'http://127.0.0.1:8080',
    'http://127.255.255.254',
    'http://127.1:8080',
    'http://[::1]:8080',
    'http://[::ffff:127.0.0.1]:8080',
    'http://[::ffff:7f00:2]',
  ])('treats %s as loopback', (url) => {
    expect(isLoopbackRequestHost(hostname(url))).toBe(true);
    expect(cliRequestInit(url, { redirect: 'error' })).toEqual({ redirect: 'error', proxy: false });
  });

  test.each([
    'http://garcon-cli.invalid:8080',
    'http://foo.localhost:8080',
    'http://localhost.fixture.invalid',
    'http://128.0.0.1',
    'http://[::2]',
    'http://[::127.0.0.1]',
    'http://[::ffff:10.0.0.1]',
  ])('leaves %s to the environment proxy', (url) => {
    expect(isLoopbackRequestHost(hostname(url))).toBe(false);
    expect(cliRequestInit(url, { redirect: 'error' })).toEqual({ redirect: 'error' });
  });

  test('reaches a loopback controller directly and other hosts through the proxy', async () => {
    let proxied = 0;
    const proxy = Bun.listen({
      hostname: '127.0.0.1',
      port: 0,
      socket: {
        open(socket) {
          proxied += 1;
          socket.write('HTTP/1.1 502 Bad Gateway\r\ncontent-length: 5\r\nconnection: close\r\n\r\nproxy');
          socket.end();
        },
        data() {},
      },
    });
    let direct = 0;
    const controller = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      fetch: () => {
        direct += 1;
        return Response.json({ chatId: '1785337200123456' });
      },
    });
    const proxyUrl = `http://127.0.0.1:${proxy.port}`;
    const request = async (baseUrl: string) => {
      const child = Bun.spawn([process.execPath, join(import.meta.dir, 'loopback-proxy-client.ts'), baseUrl], {
        env: {
          ...process.env,
          HTTP_PROXY: proxyUrl, http_proxy: proxyUrl,
          HTTPS_PROXY: proxyUrl, https_proxy: proxyUrl,
          ALL_PROXY: proxyUrl, all_proxy: proxyUrl,
          NO_PROXY: '', no_proxy: '',
        },
        stdout: 'pipe',
        stderr: 'inherit',
      });
      const [output] = await Promise.all([new Response(child.stdout).text(), child.exited]);
      return JSON.parse(output) as { chatId?: string; error?: string };
    };
    try {
      for (const host of ['127.0.0.1', 'localhost']) {
        expect(await request(`http://${host}:${controller.port}`)).toEqual({ chatId: '1785337200123456' });
      }
      expect(direct).toBe(2);
      expect(proxied).toBe(0);

      const viaProxy = await request(`http://garcon-cli.invalid:${controller.port}`);
      expect(viaProxy.chatId).toBeUndefined();
      expect(proxied).toBe(1);
      expect(direct).toBe(2);
    } finally {
      proxy.stop(true);
      controller.stop(true);
    }
  });
});
