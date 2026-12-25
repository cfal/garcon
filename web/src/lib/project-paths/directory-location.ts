import { isWithinExecutorPath } from '$shared/executor-path';
import { projectPathKey } from '$shared/project-path-preferences';

export interface TypedDirectoryPath {
	readonly directory: string;
	readonly partial: string;
}

export interface DirectoryBreadcrumb {
	readonly label: string;
	readonly path: string;
}

export function normalizeDirectoryPath(path: string): string {
	return projectPathKey(path).replace(/\/+$/, '') || '/';
}

export function isWithinBasePath(path: string, basePath: string): boolean {
	return isWithinExecutorPath(normalizeDirectoryPath(basePath), normalizeDirectoryPath(path));
}

export function splitTypedDirectoryPath(typed: string): TypedDirectoryPath {
	typed = projectPathKey(typed);
	const lastSlash = typed.lastIndexOf('/');
	if (lastSlash < 0) return { directory: '/', partial: '' };
	return { directory: typed.slice(0, lastSlash) || '/', partial: typed.slice(lastSlash + 1) };
}

export function parentDirectoryPath(path: string, basePath: string): string | null {
	const directory = normalizeDirectoryPath(path);
	if (directory === normalizeDirectoryPath(basePath)) return null;
	return splitTypedDirectoryPath(directory).directory;
}

export function directoryBreadcrumbs(path: string, basePath: string): DirectoryBreadcrumb[] {
	const base = normalizeDirectoryPath(basePath);
	const breadcrumbs = [{ label: base.split('/').filter(Boolean).at(-1) ?? '/', path: base }];
	if (!isWithinBasePath(path, base)) return breadcrumbs;
	let current = base === '/' ? '' : base;
	for (const segment of normalizeDirectoryPath(path).slice(base.length).split('/').filter(Boolean)) {
		current += `/${segment}`;
		breadcrumbs.push({ label: segment, path: current });
	}
	return breadcrumbs;
}
