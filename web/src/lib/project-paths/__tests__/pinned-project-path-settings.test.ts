import { beforeEach, describe, expect, it, vi } from 'vitest';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import {
	executorPinnedProjectPaths,
	togglePinnedProjectPathOptimistically,
} from '$lib/project-paths/pinned-project-path-settings.js';

vi.mock('$lib/api/settings.js', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

const settingsApi = await import('$lib/api/settings.js');
const mockedSettingsApi = vi.mocked(settingsApi);

describe('pinned project path settings', () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it('applies sorted optimistic pinned paths before persistence resolves', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({
				paths: {
					pinnedProjectPaths: ['/workspace/zeta'],
					browseStartPath: '',
					recentProjectPaths: [],
				},
			}),
		);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.updateRemoteSettings>>>();
		mockedSettingsApi.updateRemoteSettings.mockReturnValueOnce(pending.promise);

		const updatePromise = togglePinnedProjectPathOptimistically(store, '/workspace/alpha');
		await Promise.resolve();

		expect(store.snapshot?.paths.pinnedProjectPaths).toEqual([
			'/workspace/alpha',
			'/workspace/zeta',
		]);
		expect(mockedSettingsApi.updateRemoteSettings).toHaveBeenCalledWith({
			paths: {
				pinnedProjectPaths: ['/workspace/alpha', '/workspace/zeta'],
			},
		});

		pending.resolve({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				paths: {
					pinnedProjectPaths: ['/workspace/alpha', '/workspace/zeta'],
					browseStartPath: '',
					recentProjectPaths: [],
				},
			}),
		});
		await updatePromise;

		expect(store.snapshot?.version).toBe(2);
	});

	it('rolls back the optimistic snapshot when persistence fails', async () => {
		const store = new RemoteSettingsStore();
		const previous = makeRemoteSettingsSnapshot({
			paths: {
				pinnedProjectPaths: ['/workspace/zeta'],
				browseStartPath: '',
				recentProjectPaths: [],
			},
		});
		store.applySnapshot(previous);
		mockedSettingsApi.updateRemoteSettings.mockRejectedValueOnce(new Error('settings failed'));

		await expect(togglePinnedProjectPathOptimistically(store, '/workspace/alpha')).rejects.toThrow(
			'settings failed',
		);

		expect(store.snapshot?.paths.pinnedProjectPaths).toEqual(['/workspace/zeta']);
	});

	it('sends only the selected remote executor pins, never stale recents or other executors', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const otherId = '33333333-3333-4333-8333-333333333333';
		const store = new RemoteSettingsStore();
		const snap = makeRemoteSettingsSnapshot();
		snap.paths.byExecutor = {
			[executorId]: { defaultPath: '/default', recentPaths: ['/old'], pinnedPaths: [] },
			[otherId]: { recentPaths: [], pinnedPaths: ['/other'] },
		};
		store.applySnapshot(snap);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.updateRemoteSettings>>>();
		mockedSettingsApi.updateRemoteSettings.mockReturnValueOnce(pending.promise);
		const updating = togglePinnedProjectPathOptimistically(store, '/pin', { executorId });
		await Promise.resolve();
		expect(mockedSettingsApi.updateRemoteSettings).toHaveBeenCalledWith({ paths: { byExecutor: { [executorId]: { pinnedPaths: ['/pin'] } } } });
		expect(store.snapshot?.paths.byExecutor).toEqual({ ...snap.paths.byExecutor, [executorId]: { ...snap.paths.byExecutor[executorId], pinnedPaths: ['/pin'] } });
		const current = makeRemoteSettingsSnapshot({ version: 2, paths: { ...snap.paths, byExecutor: {
			[executorId]: { defaultPath: '/default', recentPaths: ['/new', '/old'], pinnedPaths: ['/pin'] },
			[otherId]: { recentPaths: [], pinnedPaths: ['/other-new'] },
		} } });
		pending.resolve({ success: true, settings: current });
		await updating;
		expect(store.snapshot?.paths).toEqual(current.paths);
	});

	it('reads the pins of the requested executor only', () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const snap = makeRemoteSettingsSnapshot({
			paths: { pinnedProjectPaths: ['/local-pin'], browseStartPath: '', recentProjectPaths: [] },
		});
		snap.paths.byExecutor = { [executorId]: { recentPaths: ['/recent'], pinnedPaths: ['/worker-pin'] } };

		expect(executorPinnedProjectPaths(snap, 'local')).toEqual(['/local-pin']);
		expect(executorPinnedProjectPaths(snap, null)).toEqual(['/local-pin']);
		expect(executorPinnedProjectPaths(snap, executorId)).toEqual(['/worker-pin']);
		expect(executorPinnedProjectPaths(snap, '33333333-3333-4333-8333-333333333333')).toEqual([]);
		expect(executorPinnedProjectPaths(null, executorId)).toEqual([]);
	});
});
