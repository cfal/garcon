import { parseFileLink, splitFileHref } from '$lib/chat/file-links/file-link-parser.js';
import { isImageFilePath } from '$lib/utils/file-kind.js';
import type { FileImageTarget } from '$lib/files/images/file-image-cache.svelte.js';

export type MarkdownImageFileTarget = FileImageTarget;

interface OutsideFileRoot {
	blockedReason: 'outside-root';
	fileRootPath: string;
}

type ImageFileResolution = MarkdownImageFileTarget | OutsideFileRoot | null;

export type ResolveMarkdownImageFile = (href: string) => ImageFileResolution;

export interface ResolveFileLinkTargetOptions {
	fileRootPath: string;
	sourceDirectoryPath: string;
}

export interface ResolveFileLinkFromFileOptions {
	fileRootPath: string;
	sourceFilePath: string;
}

export interface ResolvedFileLinkTarget {
	fileRootPath: string;
	relativePath: string;
	line?: number;
	col?: number;
}

const DRIVE_ROOT_RE = /^([A-Za-z]:)(?:\/(.*)|$)/;
const UNC_ROOT_RE = /^(\/\/[^/]+\/[^/]+)(?:\/(.*)|$)/;

function normalizeSlashes(path: string): string {
	return path.replace(/\\/g, '/');
}

function splitRoot(path: string): { root: string; rest: string } | null {
	const normalized = normalizeSlashes(path.trim());
	if (normalized.startsWith('//')) {
		const unc = normalized.match(UNC_ROOT_RE);
		return unc ? { root: `${unc[1]}/`, rest: unc[2] ?? '' } : null;
	}
	if (normalized.startsWith('/')) return { root: '/', rest: normalized.slice(1) };
	const drive = normalized.match(DRIVE_ROOT_RE);
	if (drive) return { root: `${drive[1]}/`, rest: drive[2] ?? '' };
	return null;
}

function normalizeAbsolutePath(path: string): string | null {
	const rootParts = splitRoot(path);
	if (!rootParts) return null;

	const segments: string[] = [];
	for (const segment of rootParts.rest.split('/')) {
		if (!segment || segment === '.') continue;
		if (segment === '..') {
			segments.pop();
			continue;
		}
		segments.push(segment);
	}

	if (rootParts.root === '/') return `/${segments.join('/')}`.replace(/\/$/, '') || '/';
	if (segments.length === 0) return rootParts.root;
	return `${rootParts.root}${segments.join('/')}`;
}

function isAbsolutePath(path: string): boolean {
	return splitRoot(path) !== null;
}

function joinUnderRoot(rootPath: string, relativePath: string): string {
	const normalizedRoot = rootPath.endsWith('/') ? rootPath.slice(0, -1) : rootPath;
	const normalizedRelative = normalizeSlashes(relativePath).replace(/^\/+/, '');
	if (normalizedRoot === '') return `/${normalizedRelative}`;
	return `${normalizedRoot}/${normalizedRelative}`;
}

function isWithinRoot(targetPath: string, rootPath: string): boolean {
	if (targetPath === rootPath) return true;
	const prefix = rootPath.endsWith('/') ? rootPath : `${rootPath}/`;
	return targetPath.startsWith(prefix);
}

function relativeFromRoot(targetPath: string, rootPath: string): string {
	if (targetPath === rootPath) return '.';
	const prefix = rootPath.endsWith('/') ? rootPath : `${rootPath}/`;
	return targetPath.slice(prefix.length);
}

function resolveFileLink(
	rawHref: string | undefined | null,
	options: ResolveFileLinkTargetOptions,
): ResolvedFileLinkTarget | OutsideFileRoot | null {
	const fileRootPath = normalizeAbsolutePath(options.fileRootPath);
	const sourceDirectoryPath = normalizeAbsolutePath(options.sourceDirectoryPath);
	if (!fileRootPath || !sourceDirectoryPath) return null;
	if (!isWithinRoot(sourceDirectoryPath, fileRootPath)) return null;

	const parsed = parseFileLink(rawHref, { projectBasePath: fileRootPath });
	if (parsed.kind !== 'file') {
		return parsed.blockedReason === 'outside-root'
			? { blockedReason: parsed.blockedReason, fileRootPath }
			: null;
	}

	const path = decodeURIComponent(splitFileHref(parsed.rawHref).path);
	const basePath = isAbsolutePath(path) ? fileRootPath : sourceDirectoryPath;
	const targetPath = normalizeAbsolutePath(joinUnderRoot(basePath, parsed.relativePath));
	if (!targetPath) return null;
	if (!isWithinRoot(targetPath, fileRootPath)) return { blockedReason: 'outside-root', fileRootPath };

	return {
		fileRootPath,
		relativePath: relativeFromRoot(targetPath, fileRootPath),
		line: parsed.line,
		col: parsed.col,
	};
}

export function resolveFileLinkTarget(
	rawHref: string | undefined | null,
	options: ResolveFileLinkTargetOptions,
): ResolvedFileLinkTarget | null {
	const result = resolveFileLink(rawHref, options);
	return result && 'blockedReason' in result ? null : result;
}

function relativeDirectoryPath(filePath: string): string {
	const normalized = normalizeSlashes(filePath);
	const separatorIndex = normalized.lastIndexOf('/');
	return separatorIndex === -1 ? '' : normalized.slice(0, separatorIndex);
}

export function resolveFileLinkFromFile(
	rawHref: string | undefined | null,
	options: ResolveFileLinkFromFileOptions,
): ResolvedFileLinkTarget | null {
	const fileRootPath = normalizeAbsolutePath(options.fileRootPath);
	const normalizedSourceFilePath = normalizeSlashes(options.sourceFilePath);
	if (!fileRootPath || isAbsolutePath(normalizedSourceFilePath)) return null;

	const sourceFilePath = normalizeAbsolutePath(
		joinUnderRoot(fileRootPath, normalizedSourceFilePath),
	);
	if (
		!sourceFilePath ||
		sourceFilePath === fileRootPath ||
		!isWithinRoot(sourceFilePath, fileRootPath)
	) {
		return null;
	}

	const directoryPath = relativeDirectoryPath(relativeFromRoot(sourceFilePath, fileRootPath));
	return resolveFileLinkTarget(rawHref, {
		fileRootPath,
		sourceDirectoryPath: joinUnderRoot(fileRootPath, directoryPath),
	});
}

function imageFileTarget(
	context: Pick<MarkdownImageFileTarget, 'executorId' | 'executorContextKey'>,
	target: ResolvedFileLinkTarget | null,
): MarkdownImageFileTarget | null {
	if (!context.executorId || !target || !isImageFilePath(target.relativePath)) return null;
	return {
		executorId: context.executorId,
		executorContextKey: context.executorContextKey,
		projectPath: target.fileRootPath,
		filePath: target.relativePath,
	};
}

export function resolveImageFileTarget(
	href: string,
	options: ResolveFileLinkTargetOptions &
		Pick<MarkdownImageFileTarget, 'executorId' | 'executorContextKey'>,
): ImageFileResolution {
	const result = resolveFileLink(href, options);
	if (result && 'blockedReason' in result) return result;
	return imageFileTarget(options, result);
}

export function resolveImageFileFromFile(
	href: string,
	options: ResolveFileLinkFromFileOptions &
		Pick<MarkdownImageFileTarget, 'executorId' | 'executorContextKey'>,
): MarkdownImageFileTarget | null {
	return imageFileTarget(options, resolveFileLinkFromFile(href, options));
}
