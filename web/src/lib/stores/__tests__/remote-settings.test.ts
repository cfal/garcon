import { beforeEach, describe, expect, it, vi } from 'vitest';
import { RemoteSettingsStore } from '../remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from './remote-settings-snapshot-fixture';

vi.mock('$lib/api/settings.js', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

const settingsApi = await import('$lib/api/settings.js');
const mockedSettingsApi = vi.mocked(settingsApi);

describe('RemoteSettingsStore', () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it('loads the initial snapshot through ensureLoaded', async () => {
		mockedSettingsApi.getRemoteSettings.mockResolvedValue(
			makeRemoteSettingsSnapshot({ version: 3 }),
		);
		const store = new RemoteSettingsStore();

		const snapshot = await store.ensureLoaded();

		expect(snapshot.version).toBe(3);
		expect(store.snapshot?.version).toBe(3);
		expect(store.status).toBe('ready');
		expect(store.error).toBeNull();
	});

	it('swallows background preload failures after storing the error state', async () => {
		mockedSettingsApi.getRemoteSettings.mockRejectedValue(new Error('network down'));
		const store = new RemoteSettingsStore();

		await expect(store.ensureLoadedInBackground()).resolves.toBeUndefined();

		expect(store.snapshot).toBeNull();
		expect(store.status).toBe('error');
		expect(store.error).toBe('network down');
	});

	it.each(['resolve', 'reject'] as const)('starts a latest read after an older pending read %ss', async (settlement) => {
		const oldRead = Promise.withResolvers<ReturnType<typeof makeRemoteSettingsSnapshot>>();
		const fresh = makeRemoteSettingsSnapshot({ version: 3 });
		mockedSettingsApi.getRemoteSettings.mockReturnValueOnce(oldRead.promise).mockResolvedValueOnce(fresh);
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 1 }));
		const previous = store.refresh();
		const previousSettled = Promise.allSettled([previous]);
		const latest = store.refreshLatest();
		expect(mockedSettingsApi.getRemoteSettings).toHaveBeenCalledTimes(1);
		if (settlement === 'resolve') oldRead.resolve(makeRemoteSettingsSnapshot({ version: 2 }));
		else oldRead.reject(new Error('older read failed'));

		expect(await latest).toEqual(fresh);
		await previousSettled;
		expect(mockedSettingsApi.getRemoteSettings).toHaveBeenCalledTimes(2);
		expect(store.error).toBeNull();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 2 }));
		expect(store.snapshot).toEqual(fresh);
	});

	it('ignores stale refresh responses after a newer snapshot is already applied', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({ version: 5, ui: { pinnedInsertPosition: 'top' } }),
		);
		mockedSettingsApi.getRemoteSettings.mockResolvedValue(
			makeRemoteSettingsSnapshot({ version: 4, ui: { pinnedInsertPosition: 'bottom' } }),
		);

		const snapshot = await store.refresh();

		expect(snapshot.version).toBe(5);
		expect(store.snapshot?.version).toBe(5);
		expect(store.snapshot?.ui.pinnedInsertPosition).toBe('top');
	});

	it('swallows background refresh failures while preserving the cached snapshot', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({ version: 5, ui: { pinnedInsertPosition: 'top' } }),
		);
		mockedSettingsApi.getRemoteSettings.mockRejectedValue(new Error('refresh failed'));

		await expect(store.refreshInBackground()).resolves.toBeUndefined();

		expect(store.snapshot?.version).toBe(5);
		expect(store.snapshot?.ui.pinnedInsertPosition).toBe('top');
		expect(store.status).toBe('ready');
		expect(store.error).toBe('refresh failed');
	});

	it('applies newer update responses', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 1 }));
		mockedSettingsApi.updateRemoteSettings.mockResolvedValue({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				ui: { pinnedInsertPosition: 'bottom' },
			}),
		});

		const snapshot = await store.update({ ui: { pinnedInsertPosition: 'bottom' } });

		expect(snapshot.version).toBe(2);
		expect(store.snapshot?.version).toBe(2);
		expect(store.snapshot?.ui.pinnedInsertPosition).toBe('bottom');
	});

	it('ignores stale update responses after a newer snapshot arrives', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(
			makeRemoteSettingsSnapshot({ version: 4, ui: { pinnedInsertPosition: 'top' } }),
		);
		mockedSettingsApi.updateRemoteSettings.mockResolvedValue({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 3,
				ui: { pinnedInsertPosition: 'bottom' },
			}),
		});

		const snapshot = await store.update({ ui: { pinnedInsertPosition: 'bottom' } });

		expect(snapshot.version).toBe(4);
		expect(store.snapshot?.version).toBe(4);
		expect(store.snapshot?.ui.pinnedInsertPosition).toBe('top');
	});

	it('keeps the newer Telegram projection when responses at the same settings version arrive in reverse order', () => {
		const store = new RemoteSettingsStore();
		const telegram = (revision: number, pendingLinkId: string) => ({
			...makeRemoteSettingsSnapshot().telegram,
			botTokenAvailable: true,
			pendingLink: true,
			pendingLinkId,
			revision,
		});
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 4, telegram: telegram(8, 'synthetic-later') }));
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 4, telegram: telegram(7, 'synthetic-earlier') }));
		expect(store.snapshot?.telegram.pendingLinkId).toBe('synthetic-later');
		expect(store.snapshot?.telegram.revision).toBe(8);
	});

	it('accepts Telegram and general settings independently by their own revisions', () => {
		const store = new RemoteSettingsStore();
		const telegram = (revision: number, pendingLinkId: string) => ({
			...makeRemoteSettingsSnapshot().telegram,
			botTokenAvailable: true,
			pendingLink: true,
			pendingLinkId,
			revision,
		});
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 5, projectBasePath: '/synthetic/newer', telegram: telegram(2, 'synthetic-old') }));
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 3, projectBasePath: '/synthetic/older', telegram: telegram(3, 'synthetic-new') }));
		expect(store.snapshot?.version).toBe(5);
		expect(store.snapshot?.projectBasePath).toBe('/synthetic/newer');
		expect(store.snapshot?.telegram.pendingLinkId).toBe('synthetic-new');
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 6, projectBasePath: '/synthetic/newest', telegram: telegram(1, 'synthetic-stale') }));
		expect(store.snapshot?.version).toBe(6);
		expect(store.snapshot?.projectBasePath).toBe('/synthetic/newest');
		expect(store.snapshot?.telegram.pendingLinkId).toBe('synthetic-new');
		const unchanged = store.snapshot;
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 2, telegram: telegram(1, 'synthetic-stale') }));
		expect(store.snapshot).toBe(unchanged);
	});

	describe('Telegram storage availability at one revision', () => {
		const at = (version: number, storageUnavailable: boolean) => makeRemoteSettingsSnapshot({
			version,
			telegram: {
				...makeRemoteSettingsSnapshot().telegram,
				revision: 4,
				...(storageUnavailable ? { storageUnavailable: true } : {}),
			},
		});

		it.each([3, 5, 6])('reports unavailable storage and ignores a delayed available status at version %i', (version) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(at(5, false));
			store.applySnapshot(at(version, true));
			expect(store.snapshot?.telegram.storageUnavailable).toBe(true);
			expect(store.snapshot?.version).toBe(Math.max(5, version));
			store.applySnapshot(at(version, false));
			store.applySnapshot(at(7, false));
			expect(store.snapshot?.version).toBe(7);
			expect(store.snapshot?.telegram.storageUnavailable).toBe(true);
		});

		it('ignores an available status read before storage became unavailable and accepts one read afterwards', async () => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(at(5, false));
			const earlier = Promise.withResolvers<ReturnType<typeof at>>();
			mockedSettingsApi.getRemoteSettings.mockReturnValueOnce(earlier.promise).mockResolvedValueOnce(at(5, false));
			const reading = store.refresh();
			store.applySnapshot(at(5, true));
			earlier.resolve(at(5, false));
			await reading;
			expect(store.snapshot?.telegram.storageUnavailable).toBe(true);
			await store.refresh();
			expect(store.snapshot?.telegram.storageUnavailable).toBeUndefined();
		});
	});

	it.each([true, undefined])('applies a token readability change reported beside older general settings (%s)', (unreadable) => {
		const store = new RemoteSettingsStore();
		const telegram = { ...makeRemoteSettingsSnapshot().telegram, botTokenAvailable: true, revision: 8 };
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 5, telegram: { ...telegram, botTokenUnreadable: unreadable ? undefined : true } }));
		const reported = makeRemoteSettingsSnapshot({ version: 4, telegram: { ...telegram, botTokenUnreadable: unreadable } });
		store.applySnapshot(reported);
		expect(store.snapshot?.telegram.botTokenUnreadable).toBe(unreadable ? undefined : true);
		store.applyBroadcast(reported);
		expect(store.snapshot?.version).toBe(5);
		expect(store.snapshot?.telegram.botTokenUnreadable).toBe(unreadable);
	});

	it.each([true, undefined] as const)('ignores token readability read before a newer change and accepts one read afterwards (%s)', async (unreadable) => {
		const store = new RemoteSettingsStore();
		const at = (version: number, botTokenUnreadable: true | undefined) => makeRemoteSettingsSnapshot({
			version, telegram: { ...makeRemoteSettingsSnapshot().telegram, botTokenAvailable: true, revision: 8, botTokenUnreadable },
		});
		const previous = unreadable ? undefined : true;
		store.applySnapshot(at(5, previous));
		const earlier = Promise.withResolvers<ReturnType<typeof at>>();
		mockedSettingsApi.getRemoteSettings.mockReturnValueOnce(earlier.promise).mockResolvedValueOnce(at(7, previous));
		const reading = store.refresh();
		store.applyBroadcast(at(5, unreadable));
		earlier.resolve(at(6, previous));
		await reading;
		expect(store.snapshot?.version).toBe(6);
		expect(store.snapshot?.telegram.botTokenUnreadable).toBe(unreadable);
		await store.refresh();
		expect(store.snapshot?.telegram.botTokenUnreadable).toBe(previous);
	});

	it('keeps an unknown toggle paused until a settled read despite a later unknown change', async () => {
		const store = new RemoteSettingsStore();
		const at = (revision: number) => makeRemoteSettingsSnapshot({
			version: 5, telegram: { ...makeRemoteSettingsSnapshot().telegram, revision },
		});
		store.applySnapshot(at(4));
		const first = Promise.withResolvers<ReturnType<typeof at>>();
		const second = Promise.withResolvers<ReturnType<typeof at>>();
		mockedSettingsApi.getRemoteSettings.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		store.reconcileUnknownTelegramToggle();
		await vi.waitFor(() => expect(mockedSettingsApi.getRemoteSettings).toHaveBeenCalledOnce());
		store.reconcileUnknownTelegramOutcome();
		store.applyBroadcast(at(5));
		expect(store.telegramOutcomeUnknown).toBe(true);
		first.resolve(at(5));
		await vi.waitFor(() => expect(mockedSettingsApi.getRemoteSettings).toHaveBeenCalledTimes(2));
		expect(store.telegramOutcomeUnknown).toBe(true);
		second.resolve(at(5));
		await vi.waitFor(() => expect(store.telegramOutcomeUnknown).toBe(false));
	});

	it('accepts a restored lower Telegram revision only from a read that no newer status overtook', async () => {
		const at = (revision: number, version = 1) => {
			const snapshot = makeRemoteSettingsSnapshot({ version });
			return { ...snapshot, telegram: { ...snapshot.telegram, revision } };
		};
		const store = new RemoteSettingsStore();
		store.applySnapshot(at(7));
		store.applyBroadcast(at(5));
		store.applySnapshot(at(5));
		expect(store.snapshot?.telegram.revision).toBe(7);

		const overtaken = Promise.withResolvers<ReturnType<typeof at>>();
		mockedSettingsApi.getRemoteSettings.mockReturnValueOnce(overtaken.promise);
		const reading = store.refresh();
		store.applyBroadcast(at(8));
		overtaken.resolve(at(7));
		await reading;
		expect(store.snapshot?.telegram.revision).toBe(8);

		mockedSettingsApi.getRemoteSettings.mockResolvedValueOnce(at(5, 0));
		await store.refreshLatest();
		expect(store.snapshot?.telegram.revision).toBe(5);
		store.applyBroadcast(at(6));
		expect(store.snapshot?.telegram.revision).toBe(6);
	});

	it('drops an expired pairing link reported beside older general settings', () => {
		const store = new RemoteSettingsStore();
		const telegram = {
			...makeRemoteSettingsSnapshot().telegram,
			botTokenAvailable: true,
			revision: 8,
		};
		store.applySnapshot(makeRemoteSettingsSnapshot({
			version: 5,
			telegram: { ...telegram, pendingLink: true, pendingLinkId: 'synthetic-link' },
		}));
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 4, telegram }));
		expect(store.snapshot?.version).toBe(5);
		expect(store.snapshot?.telegram.pendingLink).toBe(false);
		expect(store.snapshot?.telegram.pendingLinkId).toBeUndefined();
	});

	it('does not revive an expired pairing link from a delayed status at the same revision', () => {
		const store = new RemoteSettingsStore();
		const at = (revision: number, pendingLink: boolean) => makeRemoteSettingsSnapshot({
			version: 4,
			telegram: {
				...makeRemoteSettingsSnapshot().telegram,
				botTokenAvailable: true,
				revision,
				pendingLink,
				...(pendingLink ? { pendingLinkId: 'synthetic-link' } : {}),
			},
		});
		store.applySnapshot(at(8, true));
		store.applySnapshot(at(8, false));
		store.applySnapshot(at(8, true));
		expect(store.snapshot?.telegram.pendingLink).toBe(false);
		store.applySnapshot(at(9, true));
		expect(store.snapshot?.telegram.pendingLink).toBe(true);
	});

	it('keeps an unknown Telegram outcome until a later successful read', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(makeRemoteSettingsSnapshot({ version: 1 }));
		mockedSettingsApi.getRemoteSettings.mockRejectedValueOnce(new Error('offline'));
		store.reconcileUnknownTelegramOutcome();
		expect(store.telegramOutcomeUnknown).toBe(true);
		await vi.waitFor(() => expect(store.error).toBe('offline'));
		expect(store.telegramOutcomeUnknown).toBe(true);
		mockedSettingsApi.getRemoteSettings.mockResolvedValueOnce(makeRemoteSettingsSnapshot({ version: 1 }));
		await store.refresh();
		expect(store.telegramOutcomeUnknown).toBe(false);
	});

	it('waits for unfinished Telegram changes only while an outcome is unknown', async () => {
		const store = new RemoteSettingsStore();
		mockedSettingsApi.getRemoteSettings.mockResolvedValue(makeRemoteSettingsSnapshot({ version: 1 }));
		await store.refresh();
		expect(mockedSettingsApi.getRemoteSettings).toHaveBeenLastCalledWith({ telegramSettled: false });
		store.reconcileUnknownTelegramOutcome();
		await vi.waitFor(() => expect(store.telegramOutcomeUnknown).toBe(false));
		expect(mockedSettingsApi.getRemoteSettings).toHaveBeenLastCalledWith({ telegramSettled: true });
		await store.refresh();
		expect(mockedSettingsApi.getRemoteSettings).toHaveBeenLastCalledWith({ telegramSettled: false });
	});

	it('rolls back an optimistic snapshot when it is still current', () => {
		const store = new RemoteSettingsStore();
		const previous = makeRemoteSettingsSnapshot({
			version: 1,
			ui: { pinnedInsertPosition: 'top' },
		});
		const optimistic = makeRemoteSettingsSnapshot({
			version: 1,
			ui: { pinnedInsertPosition: 'bottom' },
		});
		store.applySnapshot(previous);

		const rollback = store.applyOptimisticSnapshot(optimistic);
		expect(store.snapshot).toEqual(optimistic);

		rollback();

		expect(store.snapshot).toEqual(previous);
	});

	describe('optimistic rollback across independent Telegram reconciliation', () => {
		const telegram = (revision: number) => ({
			...makeRemoteSettingsSnapshot().telegram,
			botTokenAvailable: true,
			botUsername: `synthetic_bot_${revision}`,
			revision,
		});

		function pinnedOptimistically() {
			const store = new RemoteSettingsStore();
			const previous = makeRemoteSettingsSnapshot({
				version: 5,
				paths: { pinnedProjectPaths: ['/synthetic/kept'] },
				telegram: telegram(2),
			});
			store.applySnapshot(previous);
			const rollback = store.applyOptimisticSnapshot({
				...previous,
				paths: { ...previous.paths, pinnedProjectPaths: ['/synthetic/kept', '/synthetic/pinned'] },
			});
			return { store, previous, rollback };
		}

		it('ignores a delayed stale snapshot and still restores the previous paths', () => {
			const { store, previous, rollback } = pinnedOptimistically();
			const optimistic = store.snapshot;
			store.applySnapshot(makeRemoteSettingsSnapshot({
				version: 4,
				paths: { pinnedProjectPaths: ['/synthetic/stale'] },
				telegram: telegram(2),
			}));
			expect(store.snapshot).toBe(optimistic);
			rollback();
			expect(store.snapshot).toEqual(previous);
		});

		it.each([4, 5])('restores previous general settings and retains a newer Telegram projection at general version %i', (version) => {
			const { store, previous, rollback } = pinnedOptimistically();
			store.applySnapshot(makeRemoteSettingsSnapshot({
				version,
				paths: { pinnedProjectPaths: ['/synthetic/kept'] },
				telegram: telegram(3),
			}));
			expect(store.snapshot?.telegram.revision).toBe(3);
			rollback();
			expect(store.snapshot).toEqual({ ...previous, telegram: telegram(3) });
		});

		it('keeps a Telegram change that arrived after the optimistic snapshot was read', () => {
			const store = new RemoteSettingsStore();
			const read = makeRemoteSettingsSnapshot({ version: 5, telegram: telegram(2) });
			store.applySnapshot(read);
			store.applyBroadcast({ ...read, telegram: telegram(3) });
			const rollback = store.applyOptimisticSnapshot({
				...read,
				paths: { ...read.paths, pinnedProjectPaths: ['/synthetic/pinned'] },
			});
			expect(store.snapshot?.paths.pinnedProjectPaths).toEqual(['/synthetic/pinned']);
			expect(store.snapshot?.telegram).toEqual(telegram(3));
			rollback();
			expect(store.snapshot).toEqual({ ...read, telegram: telegram(3) });
		});

		it('keeps the optimistic general settings when only the Telegram projection is newer', () => {
			const { store } = pinnedOptimistically();
			store.applySnapshot(makeRemoteSettingsSnapshot({ version: 4, telegram: telegram(3) }));
			expect(store.snapshot?.version).toBe(5);
			expect(store.snapshot?.paths.pinnedProjectPaths).toEqual(['/synthetic/kept', '/synthetic/pinned']);
			expect(store.snapshot?.telegram.revision).toBe(3);
		});
	});

	it('does not roll back over a newer snapshot', () => {
		const store = new RemoteSettingsStore();
		const previous = makeRemoteSettingsSnapshot({
			version: 1,
			ui: { pinnedInsertPosition: 'top' },
		});
		const optimistic = makeRemoteSettingsSnapshot({
			version: 1,
			ui: { pinnedInsertPosition: 'bottom' },
		});
		const newer = makeRemoteSettingsSnapshot({
			version: 2,
			ui: { pinnedInsertPosition: 'bottom' },
		});
		store.applySnapshot(previous);

		const rollback = store.applyOptimisticSnapshot(optimistic);
		store.applySnapshot(newer);
		rollback();

		expect(store.snapshot).toEqual(newer);
	});
});
