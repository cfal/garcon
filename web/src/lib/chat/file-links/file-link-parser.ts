export type FileLinkKind = 'file' | 'ignored';

export interface ParsedFileLink {
	kind: FileLinkKind;
	relativePath: string;
	rawHref: string;
	line?: number;
	col?: number;
	blockedReason?: 'outside-root' | 'root-unavailable' | 'invalid-path';
}

const SCHEME_RE = /^[a-z][a-z0-9+-]*:/i;
const PROTOCOL_RELATIVE_RE = /^\/\//;
const ABSOLUTE_UNIX_RE = /^\//;
const DRIVE_LETTER_RE = /^[A-Za-z]:[/\\]/;

function extractLineInfo(path: string): { cleanPath: string; line?: number; col?: number } {
	const hashMatch = path.match(/#L(\d+)(?:-L\d+)?$/);
	if (hashMatch) {
		return {
			cleanPath: path.slice(0, path.indexOf('#')),
			line: parseInt(hashMatch[1], 10),
		};
	}

	const colonMatch = path.match(/:(\d+)(?::(\d+))?$/);
	if (colonMatch) {
		return {
			cleanPath: path.slice(0, path.indexOf(colonMatch[0])),
			line: parseInt(colonMatch[1], 10),
			col: colonMatch[2] ? parseInt(colonMatch[2], 10) : undefined,
		};
	}

	return { cleanPath: path };
}

function stripQueryAndHash(href: string): string {
	const queryIdx = href.indexOf('?');
	const hashIdx = href.indexOf('#');
	let end = href.length;
	if (queryIdx !== -1) end = Math.min(end, queryIdx);
	if (hashIdx !== -1) end = Math.min(end, hashIdx);
	return href.slice(0, end);
}

function normalizePath(raw: string): string {
	const parts = raw.replace(/\\/g, '/').split('/');
	const result: string[] = [];
	for (const part of parts) {
		if (part === '.' || part === '') continue;
		if (part === '..') {
			result.push('..');
		} else {
			result.push(part);
		}
	}
	return result.join('/');
}

function stripBasePath(absolutePath: string, basePath: string): string | null {
	const normalizedAbsolutePath = absolutePath.replace(/\\/g, '/');
	let prefix = basePath.replace(/\\/g, '/');
	if (DRIVE_LETTER_RE.test(prefix) && normalizedAbsolutePath.startsWith('/')) prefix = `/${prefix}`;
	if (!prefix.endsWith('/')) prefix += '/';
	if (normalizedAbsolutePath.startsWith(prefix)) {
		return normalizedAbsolutePath.slice(prefix.length);
	}
	return null;
}

function matchesUncBasePath(path: string, basePath: string | undefined): boolean {
	if (!basePath || !/^\/\/[^/]+\/[^/]+(?:\/|$)/.test(basePath.replace(/\\/g, '/'))) {
		return false;
	}
	return stripBasePath(path, basePath) !== null;
}

export interface ParseFileLinkOptions {
	projectBasePath: string;
}

export function parseFileLink(
	rawHref: string | undefined | null,
	options?: ParseFileLinkOptions,
): ParsedFileLink {
	const ignored = (raw: string): ParsedFileLink => ({
		kind: 'ignored',
		relativePath: '',
		rawHref: raw,
	});

	if (!rawHref) return ignored('');

	const href = rawHref.trim();
	if (!href) return ignored(href);

	if (SCHEME_RE.test(href) && !DRIVE_LETTER_RE.test(href)) return ignored(href);

	let decoded: string;
	try {
		decoded = decodeURIComponent(href);
	} catch {
		if (PROTOCOL_RELATIVE_RE.test(href) && !matchesUncBasePath(href, options?.projectBasePath)) {
			return ignored(href);
		}
		if (ABSOLUTE_UNIX_RE.test(href) || DRIVE_LETTER_RE.test(href)) {
			return { ...ignored(href), blockedReason: 'invalid-path' };
		}
		return ignored(href);
	}
	if (SCHEME_RE.test(decoded) && !DRIVE_LETTER_RE.test(decoded)) return ignored(href);
	if (
		PROTOCOL_RELATIVE_RE.test(decoded) &&
		!matchesUncBasePath(decoded, options?.projectBasePath)
	) {
		return ignored(href);
	}

	const { cleanPath: afterLineExtract, line, col } = extractLineInfo(decoded);

	const pathOnly = stripQueryAndHash(afterLineExtract);

	const isAbsolute = ABSOLUTE_UNIX_RE.test(pathOnly) || DRIVE_LETTER_RE.test(pathOnly);
	let relativePath = pathOnly;

	if (isAbsolute) {
		const basePath = options?.projectBasePath;
		if (!basePath) return { ...ignored(href), blockedReason: 'root-unavailable' };

		const relative = stripBasePath(pathOnly, basePath);
		if (relative === null) return { ...ignored(href), blockedReason: 'outside-root' };
		relativePath = relative;
	}

	const normalized = normalizePath(relativePath);
	if (!normalized) {
		return isAbsolute ? { ...ignored(href), blockedReason: 'invalid-path' } : ignored(href);
	}
	return {
		kind: 'file',
		relativePath: normalized,
		rawHref: href,
		line,
		col,
	};
}
