import { expect, it } from 'bun:test';
import { NATIVE_AGENT_IDS, OTHER_AGENT_IDS, parseProviderProxy } from '../provider-proxy.ts';

it('restricts settings to native and other agents', () => {
  expect([...NATIVE_AGENT_IDS, ...OTHER_AGENT_IDS]).toEqual([
    'claude', 'codex', 'antigravity', 'amp', 'cursor', 'factory', 'opencode', 'pi',
  ]);
});

it('normalizes HTTP origins and distinguishes a cleared bypass from the default', () => {
  const input = { mode: 'custom', httpProxy: '  ', httpsProxy: ' HTTP://[::1]:80/ ' };
  for (const [extra, noProxy] of [[{}, 'localhost,127.0.0.1'], [{ noProxy: '' }, ''],
    [{ noProxy: ' a,, 10.0.0.0/8, *, ' }, 'a,10.0.0.0/8,*']]) {
    expect(parseProviderProxy({ ...input, ...extra })).toEqual({
      ok: true, value: { mode: 'custom', httpsProxy: 'http://[::1]', noProxy },
    });
  }
  for (const mode of ['direct', 'inherit']) {
    expect(parseProviderProxy({ mode })).toEqual({ ok: true, value: { mode } });
    expect(parseProviderProxy({ mode, noProxy: '' }).ok).toBe(false);
  }
});

it('limits the normalized origin after internationalized host expansion', () => {
  const httpProxy = 'http://' + 'é.'.repeat(300) + 'example';
  expect(new TextEncoder().encode(httpProxy).length).toBeLessThan(2048);
  expect(new URL(httpProxy).origin.length).toBeGreaterThan(2048);
  expect(parseProviderProxy({ mode: 'custom', httpProxy })).toEqual({ ok: false, field: 'httpProxy' });
});

it('rejects malformed or ambiguous values without returning addresses', () => {
  for (const array of [['direct'], ['custom', 'http://proxy']]) {
    expect(parseProviderProxy(array).ok).toBe(false);
  }
  const custom = { mode: 'custom', httpProxy: 'http://proxy' };
  for (const httpProxy of ['http://@host', 'http://user:key@host', 'https://host', 'http:///host',
    'http://host:0', 'http://host:', 'http://host:65536', 'http://host:-1', 'http://host/..',
    'http://host/%2e', 'http://host?', 'http://host#', 'http://host\\', 'http://host\n',
    'http://host' + ' '.repeat(2048), '', null]) {
    expect(parseProviderProxy({ ...custom, httpProxy })).toEqual({ ok: false, field: 'httpProxy' });
  }
  for (const extra of [{ mode: 'other' }, { http_proxy: '' }, { HTTP_PROXY: '' }, { noProxy: null },
    { noProxy: '\0' }, { noProxy: 'é'.repeat(2049) }, { httpsProxy: null }]) {
    expect(parseProviderProxy({ ...custom, ...extra }).ok).toBe(false);
  }
});
