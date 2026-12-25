import { afterEach, expect, it, vi } from 'vitest';
import type { FileTreeResponse } from '$shared/file-contracts';
import { FileTreeDirectoryLoader } from '../file-tree-directory-loader.svelte';

afterEach(() => vi.unstubAllGlobals());

function treeRequest(input: Parameters<typeof fetch>[0]) {
	const url = new URL(
		input instanceof Request ? input.url : String(input),
		'https://example.invalid',
	);
	return { path: url.pathname, query: Object.fromEntries(url.searchParams) };
}

function listing(root: string) {
	return Response.json({
		fileRootPath: root,
		homeDirectory: null,
		directory: {
			path: root,
			relativePath: '',
			parentPath: null,
			breadcrumbs: [{ name: root, path: root }],
		},
		entries: [],
	} satisfies FileTreeResponse);
}

function failure(errorCode: string, status = 404) {
	return Response.json({ error: 'Cannot list', errorCode }, { status });
}

async function setup() {
	const request = vi.fn<typeof fetch>().mockResolvedValueOnce(listing('/local'));
	vi.stubGlobal('fetch', request);
	const loader = new FileTreeDirectoryLoader({ clearFilter: vi.fn(), visibleRows: () => [] });
	loader.activate();
	loader.browseExecutor('local');
	await vi.waitFor(() => expect(loader.currentDirectoryPath).toBe('/local'));
	request.mockClear();
	return { loader, request };
}

it.each(['FILE_TREE_DIRECTORY_NOT_FOUND', 'FILE_TREE_DIRECTORY_REQUIRED', 'outside_project_base'])(
	'retries at the remote root when a carried path fails with %s',
	async (code) => {
		const { loader, request } = await setup();
		request.mockResolvedValueOnce(failure(code)).mockResolvedValueOnce(listing('/remote'));
		loader.browseExecutor('worker');
		await vi.waitFor(() => expect(loader.currentDirectoryPath).toBe('/remote'));
		expect(request.mock.calls.map(([url]) => treeRequest(url))).toEqual([
			{ path: '/api/v1/files/tree', query: { executorId: 'worker', path: '/local' } },
			{ path: '/api/v1/files/tree', query: { executorId: 'worker' } },
		]);
		expect(loader.effectiveProjectKey).toBe('executor:worker');
	},
);

it('keeps permission failures at the requested destination without falling back', async () => {
	const { loader, request } = await setup();
	request.mockResolvedValueOnce(failure('FORBIDDEN', 403));
	loader.browseExecutor('worker');
	await vi.waitFor(() => expect(loader.navigation.kind).toBe('error'));
	expect(loader.navigation).toMatchObject({
		target: { path: '/local' },
		previous: null,
		error: { status: 403, retryable: false },
	});
	expect(request).toHaveBeenCalledOnce();
});

it('does not loop when the remote root itself is missing', async () => {
	const { loader, request } = await setup();
	request.mockResolvedValueOnce(failure('FILE_TREE_DIRECTORY_NOT_FOUND'));
	loader.browseExecutor('worker', {
		path: '',
		breadcrumbs: [],
		label: '',
		reason: 'executor-switch',
	});
	await vi.waitFor(() => expect(loader.navigation.kind).toBe('error'));
	expect(request).toHaveBeenCalledOnce();
});

it('coalesces refreshes and ignores a late failure after reset', async () => {
	const { loader, request } = await setup();
	const pending = Promise.withResolvers<Response>();
	request.mockReturnValueOnce(pending.promise);
	const refresh = loader.refresh();
	await loader.refresh();
	expect(request).toHaveBeenCalledOnce();
	loader.reset();
	expect(request.mock.calls[0][1]?.signal?.aborted).toBe(true);
	pending.reject(new Error('late failure'));
	await refresh;
	expect(loader.refreshError).toBeNull();
	expect(loader.isRefreshing).toBe(false);
	expect(loader.navigation.kind).toBe('idle');
	expect(loader.effectiveProjectKey).toBeNull();
});

it('keeps the replacement child request pending after a stale failure', async () => {
	const { loader, request } = await setup();
	const old = Promise.withResolvers<Response>();
	const current = Promise.withResolvers<Response>();
	request.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);
	const first = loader.fetchChildren('/local/src');
	loader.deactivate();
	loader.activate();
	const second = loader.fetchChildren('/local/src');
	old.reject(new Error('late'));
	await first;
	expect(loader.loadingDirs.has('/local/src')).toBe(true);
	expect(loader.childErrors.size).toBe(0);
	current.resolve(listing('/local/src'));
	await second;
	expect(loader.childrenCache.get('/local/src')).toEqual([]);
	expect(loader.loadingDirs.size).toBe(0);
});

it('clears retained paths while offline and reloads on reconnection', async () => {
	const { loader, request } = await setup();
	loader.setExecutorAvailable(false);
	loader.invalidateExecutorPaths();
	expect(loader.retainedResponse).toBeNull();
	expect(loader.currentBreadcrumbs).toEqual([]);
	expect(request).not.toHaveBeenCalled();
	request.mockResolvedValueOnce(listing('/new'));
	loader.setExecutorAvailable(true);
	await vi.waitFor(() => expect(loader.currentDirectoryPath).toBe('/new'));
	expect(treeRequest(request.mock.calls[0][0])).toEqual({
		path: '/api/v1/files/tree',
		query: { executorId: 'local', path: '/local' },
	});
});

it('ignores empty reveal paths and consumes a successful focus request only once', async () => {
	const { loader, request } = await setup();
	expect(await loader.revealFile('///')).toBe(false);
	expect(request).not.toHaveBeenCalled();
	request.mockResolvedValueOnce(listing('/local'));
	await loader.navigateTo({
		path: '/local',
		label: 'local',
		breadcrumbs: [],
		reason: 'directory-link',
		focusPathOnSuccess: '/local/a',
	});
	expect(loader.consumeFocusPathAfterNavigation()).toBe('/local/a');
	expect(loader.consumeFocusPathAfterNavigation()).toBeNull();
});
