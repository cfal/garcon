export const DEFAULT_NO_PROXY = 'localhost,127.0.0.1';
export const NATIVE_AGENT_IDS = ['claude', 'codex', 'antigravity'] as const;
export const OTHER_AGENT_IDS = ['amp', 'cursor', 'factory', 'fx', 'opencode', 'pi'] as const;
export type ProxyAgentId = typeof NATIVE_AGENT_IDS[number] | typeof OTHER_AGENT_IDS[number];

export type ProviderProxyPolicy =
  | { mode: 'inherit' }
  | { mode: 'direct' }
  | { mode: 'custom'; httpProxy?: string; httpsProxy?: string; noProxy: string };

type Result = { ok: true; value: ProviderProxyPolicy }
  | { ok: false; field: 'mode' | 'httpProxy' | 'httpsProxy' | 'noProxy' };

function validText(value: unknown, limit: number): value is string {
  return typeof value === 'string' && new TextEncoder().encode(value).length <= limit
    && !/\p{Cc}/u.test(value);
}

const MAX_PROXY_BYTES = 2048;

function origin(value: unknown): string | null {
  if (!validText(value, MAX_PROXY_BYTES)) return null;
  const address = value.trim();
  if (!address) return '';
  if (!/^http:\/\/(?:\[[\da-f:.]+\]|[^\s:/\\?#@\[\]]+)(?::\d+)?\/?$/i.test(address)) return null;
  try {
    const url = new URL(address);
    return url.port === '0' || !validText(url.origin, MAX_PROXY_BYTES) ? null : url.origin;
  } catch {
    return null;
  }
}

export function parseProviderProxy(input: unknown): Result {
  const invalid = { ok: false, field: 'mode' } as const;
  if (!input || typeof input !== 'object' || Array.isArray(input)) return invalid;
  const fields = input as Record<string, unknown>;
  const { mode, httpProxy = '', httpsProxy = '', noProxy = DEFAULT_NO_PROXY } = fields;
  const keys = Object.keys(fields);
  if (mode === 'inherit' || mode === 'direct') {
    return keys.length === 1 ? { ok: true, value: { mode } } : invalid;
  }
  if (mode !== 'custom' || keys.some(key => !['mode', 'httpProxy', 'httpsProxy', 'noProxy'].includes(key))) return invalid;
  const http = origin(httpProxy);
  const https = origin(httpsProxy);
  if (http === null) return { ok: false, field: 'httpProxy' };
  if (https === null) return { ok: false, field: 'httpsProxy' };
  if (!http && !https) return { ok: false, field: 'httpProxy' };
  if (!validText(noProxy, 4096)) return { ok: false, field: 'noProxy' };
  return { ok: true, value: {
    mode,
    ...(http && { httpProxy: http }),
    ...(https && { httpsProxy: https }),
    noProxy: noProxy.split(',').map(entry => entry.trim()).filter(Boolean).join(','),
  } };
}
