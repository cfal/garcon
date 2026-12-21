import { BROWSER_MAX_PATTERN_BYTES } from '$shared/browser';

export interface BrowserSitePattern {
	readonly scheme: 'http' | 'https' | null;
	readonly host: string;
	readonly wildcard: boolean;
	readonly port: number | null;
}

export type BrowserSitePatternProblem = 'empty' | 'too-long' | 'invalid';

const IPV4 = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const DEFAULT_PORTS: Record<string, number> = { 'http:': 80 };

export function parseBrowserSitePattern(
	raw: string,
): { pattern: BrowserSitePattern } | { problem: BrowserSitePatternProblem } {
	const text = raw.trim().toLowerCase();
	if (!text) return { problem: 'empty' };
	if (new TextEncoder().encode(text).byteLength > BROWSER_MAX_PATTERN_BYTES)
		return { problem: 'too-long' };
	let scheme: BrowserSitePattern['scheme'] = null;
	let rest = text;
	const separator = text.indexOf('://');
	if (separator >= 0) {
		const candidate = text.slice(0, separator);
		if (candidate !== 'http' && candidate !== 'https') return { problem: 'invalid' };
		scheme = candidate;
		rest = text.slice(separator + 3);
	}
	const wildcard = rest.startsWith('*.');
	if (wildcard) rest = rest.slice(2);
	if (!rest || /[/\\?#@*\s]/.test(rest) || rest.endsWith(':')) return { problem: 'invalid' };
	let probe: URL;
	try {
		probe = new URL(`http://${rest}`);
	} catch {
		return { problem: 'invalid' };
	}
	if (probe.pathname !== '/') return { problem: 'invalid' };
	const host = probe.hostname.endsWith('.') ? probe.hostname.slice(0, -1) : probe.hostname;
	const ip = host.startsWith('[') || IPV4.test(host);
	if (!host || host.split('.').some((label) => !label) || (wildcard && ip))
		return { problem: 'invalid' };
	const bracketed = rest.startsWith('[');
	const hasPort = bracketed ? /\]:/.test(rest) : rest.includes(':');
	const port = hasPort
		? probe.port
			? Number(probe.port)
			: (DEFAULT_PORTS[probe.protocol] ?? null)
		: null;
	return { pattern: { scheme, host, wildcard, port } };
}

export function browserSitePatternKey(pattern: BrowserSitePattern): string {
	return [pattern.scheme ?? '', pattern.wildcard ? '*' : '', pattern.host, pattern.port ?? ''].join(
		'|',
	);
}
