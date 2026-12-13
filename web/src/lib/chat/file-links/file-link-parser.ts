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
const HREF_PARTS_RE = /^([^?#]*)(\?[^#]*)?(#.*)?$/s;
const LINE_ANCHOR_RE = /^#L(\d+)(?:-L\d+)?$/;
const LINE_COLUMN_SUFFIX_RE = /(?::(?:\d|%3\d)+){1,2}$/;

export function splitFileHref(href: string) {
	const [, path, query = '', fragment = ''] = HREF_PARTS_RE.exec(href)!;
	return { path, query, fragment };
}

function decodeFileHref(href: string): { path: string; line?: number; col?: number } {
	const { path, query, fragment } = splitFileHref(href);
	if (query || fragment) {
		if (query) decodeURIComponent(query);
		const anchor = LINE_ANCHOR_RE.exec(decodeURIComponent(fragment));
		return { path: decodeURIComponent(path), line: anchor ? Number(anchor[1]) : undefined };
	}

	const position = LINE_COLUMN_SUFFIX_RE.exec(path);
	if (!position) return { path: decodeURIComponent(path) };

	const [, line, col] = decodeURIComponent(position[0]).split(':');
	return {
		path: decodeURIComponent(path.slice(0, position.index)),
		line: Number(line),
		col: col ? Number(col) : undefined,
	};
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

	let decoded;
	try {
		decoded = decodeFileHref(href);
	} catch {
		if (PROTOCOL_RELATIVE_RE.test(href) && !matchesUncBasePath(href, options?.projectBasePath)) {
			return ignored(href);
		}
		if (ABSOLUTE_UNIX_RE.test(href) || DRIVE_LETTER_RE.test(href)) {
			return { ...ignored(href), blockedReason: 'invalid-path' };
		}
		return ignored(href);
	}
	const { path, line, col } = decoded;
	if (SCHEME_RE.test(path) && !DRIVE_LETTER_RE.test(path)) return ignored(href);
	if (PROTOCOL_RELATIVE_RE.test(path) && !matchesUncBasePath(path, options?.projectBasePath)) {
		return ignored(href);
	}

	const isAbsolute = ABSOLUTE_UNIX_RE.test(path) || DRIVE_LETTER_RE.test(path);
	let relativePath = path;

	if (isAbsolute) {
		const basePath = options?.projectBasePath;
		if (!basePath) return { ...ignored(href), blockedReason: 'root-unavailable' };

		const relative = stripBasePath(path, basePath);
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
