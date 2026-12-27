import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	beginTelegramRecipientLink,
	clearTelegramBotToken,
	clearTelegramRecipient,
	getRemoteSettings,
	resolveTelegramRecipientLink,
	saveTelegramBotToken,
	sendTelegramTest,
	testTelegramBotToken,
	updateRemoteSettings,
} from '$lib/api/settings.js';
import { ApiError } from '$lib/api/client.js';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import type { RemoteTelegramStatus } from '$shared/settings';
import { TelegramSettingsState } from '../telegram-settings-state.svelte';

vi.mock('$lib/api/settings.js', () => ({
	beginTelegramRecipientLink: vi.fn(),
	clearTelegramBotToken: vi.fn(),
	clearTelegramRecipient: vi.fn(),
	getRemoteSettings: vi.fn(),
	resolveTelegramRecipientLink: vi.fn(),
	saveTelegramBotToken: vi.fn(),
	sendTelegramTest: vi.fn(),
	testTelegramBotToken: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

const pairingUrl = 'https://t.me/synthetic_bot?start=synthetic-pairing';
const configured: RemoteTelegramStatus = {
	botTokenAvailable: true,
	botUsername: 'synthetic_bot',
	botFirstName: 'Synthetic',
	recipientUsername: null,
	recipientDisplayName: null,
	recipientLinked: false,
	pendingLink: false,
};

function snapshot(version: number, telegram: Partial<RemoteTelegramStatus> = {}) {
	return makeRemoteSettingsSnapshot({
		version,
		telegram: { ...configured, revision: version, ...telegram },
	});
}

async function linkedState() {
	const store = new RemoteSettingsStore();
	store.applySnapshot(snapshot(1));
	const telegram = new TelegramSettingsState(store);
	vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
		success: true,
		linkUrl: pairingUrl,
		linkId: 'synthetic-link-1',
		telegramRevision: 2,
		settings: snapshot(2, { pendingLink: true, pendingLinkId: 'synthetic-link-1' }),
	});
	telegram.syncWithSettings();
	await vi.waitFor(() => expect(telegram.operation).toBeNull());
	return { store, telegram };
}

describe('TelegramSettingsState', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(getRemoteSettings).mockReturnValue(new Promise(() => {}));
	});

	it('holds the pairing URL from the link response only while the server reports it pending', async () => {
		const { store, telegram } = await linkedState();
		expect(telegram.linkUrl).toBe(pairingUrl);
		expect(store.snapshot?.telegram).not.toHaveProperty('linkUrl');

		store.applySnapshot(snapshot(3));
		expect(telegram.linkUrl).toBeNull();
		telegram.syncWithSettings();
		store.applySnapshot(snapshot(4, { pendingLink: true }));
		expect(telegram.linkUrl).toBeNull();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
		expect(telegram.operation).toBeNull();
	});

	it('drops the pairing URL once the recipient is linked', async () => {
		const { store, telegram } = await linkedState();
		vi.mocked(resolveTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			telegramRevision: 3,
			settings: snapshot(3, { recipientLinked: true, recipientUsername: 'synthetic_user' }),
		});
		await telegram.resolveLink();
		expect(telegram.linkUrl).toBeNull();
		store.applySnapshot(snapshot(4, { pendingLink: true }));
		expect(telegram.linkUrl).toBeNull();
	});

	it.each([
		['clearRecipient', clearTelegramRecipient],
		['clearToken', clearTelegramBotToken],
	] as const)('drops the pairing URL after %s', async (operation, request) => {
		const { store, telegram } = await linkedState();
		vi.mocked(request).mockResolvedValueOnce({
			success: true,
			telegramRevision: 3,
			settings: snapshot(3, { pendingLink: true }),
		});
		await telegram[operation]();
		expect(request).toHaveBeenCalledOnce();
		expect(telegram.linkUrl).toBeNull();
		store.applySnapshot(snapshot(4, { pendingLink: true }));
		expect(telegram.linkUrl).toBeNull();
	});

	it('invalidates the shown pairing URL when a replacement starts and keeps the link pending when its response is lost', async () => {
		const { store, telegram } = await linkedState();
		expect(telegram.linkUrl).toBe(pairingUrl);
		const lost = Promise.withResolvers<Awaited<ReturnType<typeof beginTelegramRecipientLink>>>();
		vi.mocked(beginTelegramRecipientLink).mockReturnValueOnce(lost.promise);
		const replacing = telegram.replaceLink();
		expect(telegram.operation).toBe('createLink');
		expect(telegram.linkUrl).toBeNull();

		store.applySnapshot(snapshot(3, { pendingLink: true }));
		vi.mocked(getRemoteSettings).mockResolvedValueOnce(snapshot(3, { pendingLink: true }));
		lost.reject(new TypeError('Failed to fetch'));
		await replacing;
		telegram.syncWithSettings();
		expect(telegram.operation).toBeNull();
		await vi.waitFor(() => expect(telegram.changesPaused).toBe(false));
		expect(telegram.linkPending).toBe(true);
		expect(telegram.linkUrl).toBeNull();
		expect(beginTelegramRecipientLink).toHaveBeenCalledTimes(2);

		const replacementUrl = 'https://t.me/synthetic_bot?start=synthetic-replacement';
		vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			linkUrl: replacementUrl,
			linkId: 'synthetic-link-2',
			telegramRevision: 4,
			settings: snapshot(4, { pendingLink: true, pendingLinkId: 'synthetic-link-2' }),
		});
		await telegram.replaceLink();
		expect(telegram.linkUrl).toBe(replacementUrl);
		expect(telegram.recipientResult).toBeNull();
	});

	it('keeps the shown pairing URL when a replacement is not admitted', async () => {
		const { telegram } = await linkedState();
		const pending =
			Promise.withResolvers<Awaited<ReturnType<typeof resolveTelegramRecipientLink>>>();
		vi.mocked(resolveTelegramRecipientLink).mockReturnValueOnce(pending.promise);
		const resolving = telegram.resolveLink();
		await telegram.replaceLink();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
		expect(telegram.linkUrl).toBe(pairingUrl);
		pending.resolve({
			success: false,
			error: 'Not yet',
			telegramRevision: 3,
			settings: snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-1' }),
		});
		await resolving;
		expect(telegram.linkUrl).toBe(pairingUrl);
	});

	it('shows only the URL of the link the server currently expects when replacements from two panels finish out of order', async () => {
		const { store, telegram: first } = await linkedState();
		const earlier = Promise.withResolvers<Awaited<ReturnType<typeof beginTelegramRecipientLink>>>();
		vi.mocked(beginTelegramRecipientLink).mockReturnValueOnce(earlier.promise);
		const firstReplacement = first.replaceLink();
		first.dispose();

		const second = new TelegramSettingsState(store);
		second.syncWithSettings();
		const laterUrl = 'https://t.me/synthetic_bot?start=synthetic-later';
		vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			linkUrl: laterUrl,
			linkId: 'synthetic-link-later',
			telegramRevision: 3,
			settings: snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-later' }),
		});
		await second.replaceLink();
		expect(second.linkUrl).toBe(laterUrl);

		earlier.resolve({
			success: true,
			linkUrl: 'https://t.me/synthetic_bot?start=synthetic-earlier',
			linkId: 'synthetic-link-earlier',
			telegramRevision: 4,
			settings: snapshot(4, { pendingLink: true, pendingLinkId: 'synthetic-link-earlier' }),
		});
		await firstReplacement;
		expect(store.snapshot?.telegram?.pendingLinkId).toBe('synthetic-link-earlier');
		expect(second.linkPending).toBe(true);
		expect(second.linkUrl).toBeNull();
		second.syncWithSettings();
		store.applySnapshot(snapshot(5, { pendingLink: true, pendingLinkId: 'synthetic-link-later' }));
		expect(second.linkUrl).toBeNull();
		expect(first.linkUrl).toBeNull();
	});

	it('keeps the current pairing URL when an earlier committed replacement answers last at the same settings version', async () => {
		const { store, telegram: first } = await linkedState();
		const earlier = Promise.withResolvers<Awaited<ReturnType<typeof beginTelegramRecipientLink>>>();
		vi.mocked(beginTelegramRecipientLink).mockReturnValueOnce(earlier.promise);
		const firstReplacement = first.replaceLink();
		first.dispose();

		const second = new TelegramSettingsState(store);
		second.syncWithSettings();
		const laterUrl = 'https://t.me/synthetic_bot?start=synthetic-committed-later';
		vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			linkUrl: laterUrl,
			linkId: 'synthetic-committed-later',
			telegramRevision: 3,
			settings: snapshot(2, {
				pendingLink: true,
				pendingLinkId: 'synthetic-committed-later',
				revision: 3,
			}),
		});
		await second.replaceLink();
		expect(second.linkUrl).toBe(laterUrl);

		earlier.resolve({
			success: true,
			linkUrl: 'https://t.me/synthetic_bot?start=synthetic-committed-earlier',
			linkId: 'synthetic-committed-earlier',
			telegramRevision: 2,
			settings: snapshot(2, {
				pendingLink: true,
				pendingLinkId: 'synthetic-committed-earlier',
				revision: 2,
			}),
		});
		await firstReplacement;
		expect(store.snapshot?.telegram.pendingLinkId).toBe('synthetic-committed-later');
		second.syncWithSettings();
		expect(second.linkUrl).toBe(laterUrl);
	});

	it('drops the pairing URL on dispose', async () => {
		const { telegram } = await linkedState();
		telegram.dispose();
		expect(telegram.linkUrl).toBeNull();
	});

	it('drops a rejected pairing URL and refreshes the status when the link expired', async () => {
		const { telegram } = await linkedState();
		vi.mocked(getRemoteSettings).mockResolvedValueOnce(snapshot(2, { pendingLink: false }));
		vi.mocked(resolveTelegramRecipientLink).mockRejectedValueOnce(
			new ApiError(
				409,
				'Telegram link expired or changed. Start a new link.',
				'telegram_link_changed',
			),
		);
		await telegram.resolveLink();
		expect(telegram.linkUrl).toBeNull();
		expect(telegram.recipientResult?.message).toContain('Telegram link expired or changed');
		expect(telegram.changesPaused).toBe(false);
		await vi.waitFor(() => expect(telegram.linkPending).toBe(false));
		expect(getRemoteSettings).toHaveBeenCalledOnce();
	});

	it('keeps the pairing URL when checking for messages fails for another reason', async () => {
		const { telegram } = await linkedState();
		vi.mocked(resolveTelegramRecipientLink).mockRejectedValueOnce(
			new ApiError(409, 'Telegram is busy', 'SYNTHETIC_CONFLICT'),
		);
		await telegram.resolveLink();
		expect(telegram.linkUrl).toBe(pairingUrl);
		expect(getRemoteSettings).not.toHaveBeenCalled();
	});

	it('never shows a pairing URL whose response arrives after the session was lost', async () => {
		const { telegram } = await linkedState();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof beginTelegramRecipientLink>>>();
		vi.mocked(beginTelegramRecipientLink).mockReturnValueOnce(pending.promise);
		const replacing = telegram.replaceLink();
		telegram.token = 'synthetic-draft';
		telegram.discardCredentials();
		pending.resolve({
			success: true,
			linkUrl: pairingUrl,
			linkId: 'synthetic-link-2',
			telegramRevision: 3,
			settings: snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-2' }),
		});
		await replacing;
		expect(telegram.token).toBe('');
		expect(telegram.linkPending).toBe(true);
		expect(telegram.linkUrl).toBeNull();
		expect(telegram.operation).toBeNull();
	});

	it('creates one link per bot identity when no link is pending', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1));
		const telegram = new TelegramSettingsState(store);
		const response =
			Promise.withResolvers<Awaited<ReturnType<typeof beginTelegramRecipientLink>>>();
		vi.mocked(beginTelegramRecipientLink).mockReturnValueOnce(response.promise);
		telegram.syncWithSettings();
		telegram.syncWithSettings();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
		response.resolve({
			success: true,
			linkUrl: pairingUrl,
			linkId: 'synthetic-link-3',
			telegramRevision: 2,
			settings: snapshot(2, { pendingLink: true, pendingLinkId: 'synthetic-link-3' }),
		});
		await vi.waitFor(() => expect(telegram.linkUrl).toBe(pairingUrl));
		telegram.syncWithSettings();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();

		store.applySnapshot(snapshot(3, { botUsername: 'replacement_bot' }));
		vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			linkUrl: 'https://t.me/replacement_bot?start=synthetic-pairing',
			linkId: 'synthetic-link-4',
			telegramRevision: 4,
			settings: snapshot(4, {
				botUsername: 'replacement_bot',
				pendingLink: true,
				pendingLinkId: 'synthetic-link-4',
			}),
		});
		telegram.syncWithSettings();
		expect(beginTelegramRecipientLink).toHaveBeenCalledTimes(2);
		await vi.waitFor(() =>
			expect(telegram.linkUrl).toBe('https://t.me/replacement_bot?start=synthetic-pairing'),
		);
	});

	describe('bot token draft', () => {
		const draft = 'synthetic-bot-token';

		function unconfiguredState() {
			const store = new RemoteSettingsStore();
			store.applySnapshot(
				snapshot(1, { botTokenAvailable: false, botUsername: null, botFirstName: null }),
			);
			const telegram = new TelegramSettingsState(store);
			telegram.syncWithSettings();
			telegram.token = draft;
			return { store, telegram };
		}

		it('discards the draft on dispose while a save is pending and keeps it empty after the save settles', async () => {
			const { telegram } = unconfiguredState();
			const response = Promise.withResolvers<Awaited<ReturnType<typeof saveTelegramBotToken>>>();
			vi.mocked(saveTelegramBotToken).mockReturnValueOnce(response.promise);
			const saving = telegram.saveToken();
			expect(saveTelegramBotToken).toHaveBeenCalledWith(draft, 1);
			telegram.dispose();
			expect(telegram.token).toBe('');
			response.resolve({ success: true, telegramRevision: 2, settings: snapshot(2) });
			await saving;
			expect(telegram.token).toBe('');
		});

		it('discards the draft once settings report the token configured after the save response is lost', async () => {
			const { store, telegram } = unconfiguredState();
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await telegram.saveToken();
			expect(telegram.changesPaused).toBe(true);
			expect(telegram.token).toBe(draft);
			vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
				success: true,
				linkUrl: pairingUrl,
				linkId: 'synthetic-link-5',
				telegramRevision: 3,
				settings: snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-5' }),
			});
			store.applySnapshot(snapshot(2));
			telegram.syncWithSettings();
			expect(telegram.botAvailable).toBe(true);
			expect(telegram.token).toBe('');
			await vi.waitFor(() => expect(telegram.operation).toBeNull());
			expect(telegram.token).toBe('');
		});

		it('refreshes and shows the other bot when a save was based on older settings', async () => {
			const { store, telegram } = unconfiguredState();
			vi.mocked(getRemoteSettings).mockResolvedValueOnce(
				snapshot(4, { botUsername: 'other_bot', recipientLinked: true }),
			);
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(
				new ApiError(409, 'Telegram settings changed. Try again.', 'NOTIFICATION_SETTINGS_CHANGED'),
			);
			await telegram.saveToken();
			expect(telegram.changesPaused).toBe(false);
			expect(telegram.tokenResult?.message).toContain('Telegram settings changed');
			await vi.waitFor(() => expect(store.snapshot?.telegram.botUsername).toBe('other_bot'));
			vi.mocked(clearTelegramBotToken).mockResolvedValueOnce({
				success: true,
				telegramRevision: 5,
				settings: snapshot(5, { botTokenAvailable: false }),
			});
			await telegram.clearToken();
			expect(clearTelegramBotToken).toHaveBeenCalledWith(4);
		});

		it('keeps the draft when validation rejects the token', async () => {
			const { telegram } = unconfiguredState();
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(
				new ApiError(400, 'Token rejected', 'telegram_token_test_failed'),
			);
			await telegram.saveToken();
			telegram.syncWithSettings();
			expect(telegram.botAvailable).toBe(false);
			expect(telegram.tokenResult?.ok).toBe(false);
			expect(telegram.token).toBe(draft);
			expect(telegram.canSaveToken).toBe(true);
			expect(getRemoteSettings).not.toHaveBeenCalled();

			vi.mocked(saveTelegramBotToken).mockResolvedValueOnce({
				success: true,
				telegramRevision: 2,
				settings: snapshot(2),
			});
			await telegram.saveToken();
			expect(saveTelegramBotToken).toHaveBeenCalledTimes(2);
			expect(telegram.botAvailable).toBe(true);
		});

		it.each([
			['a lost response', new TypeError('Failed to fetch')],
			['an intermediary gateway failure', new ApiError(502, 'Bad Gateway')],
			['a proxy refusal', new ApiError(403, 'Forbidden')],
			[
				'a storage-unavailable response',
				new ApiError(503, 'Storage unavailable', 'NOTIFICATION_STORAGE_UNAVAILABLE'),
			],
			[
				'a committed change without a reply',
				new ApiError(500, 'Refresh required', 'NOTIFICATION_SETTINGS_REFRESH_REQUIRED'),
			],
		])(
			'blocks token saves after %s until a post-failure settings refresh completes',
			async (_case, failure) => {
				const { store, telegram } = unconfiguredState();
				const refreshed = Promise.withResolvers<ReturnType<typeof snapshot>>();
				vi.mocked(getRemoteSettings).mockReturnValueOnce(refreshed.promise);
				vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(failure);
				await telegram.saveToken();
				expect(telegram.token).toBe(draft);
				expect(telegram.changesPaused).toBe(true);
				expect(telegram.tokenResult).toBeNull();
				expect(telegram.canSaveToken).toBe(false);
				await telegram.saveToken();
				expect(saveTelegramBotToken).toHaveBeenCalledOnce();
				expect(getRemoteSettings).toHaveBeenCalledOnce();

				store.applySnapshot(snapshot(0, { botTokenAvailable: false }));
				telegram.syncWithSettings();
				expect(telegram.canSaveToken).toBe(false);

				refreshed.resolve(
					snapshot(1, { botTokenAvailable: false, botUsername: null, botFirstName: null }),
				);
				await vi.waitFor(() => expect(telegram.changesPaused).toBe(false));
				telegram.syncWithSettings();
				expect(telegram.tokenResult).toBeNull();
				expect(telegram.token).toBe(draft);
				expect(telegram.canSaveToken).toBe(true);
				vi.mocked(saveTelegramBotToken).mockResolvedValueOnce({
					success: true,
					telegramRevision: 2,
					settings: snapshot(2),
				});
				await telegram.saveToken();
				expect(saveTelegramBotToken).toHaveBeenCalledTimes(2);
			},
		);

		const unconfiguredStatus = {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			revision: 1,
		};

		async function unconfirmedSave() {
			const state = unconfiguredState();
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await state.telegram.saveToken();
			expect(state.telegram.changesPaused).toBe(true);
			return state;
		}

		function settle() {
			return new Promise((resolve) => setTimeout(resolve, 0));
		}

		it('keeps the token guard until a settings read issued after the failure completes', async () => {
			const { store, telegram } = unconfiguredState();
			const earlier = Promise.withResolvers<ReturnType<typeof snapshot>>();
			const later = Promise.withResolvers<ReturnType<typeof snapshot>>();
			vi.mocked(getRemoteSettings)
				.mockReturnValueOnce(earlier.promise)
				.mockReturnValueOnce(later.promise);
			const inFlight = store.refresh();
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await telegram.saveToken();
			expect(getRemoteSettings).toHaveBeenCalledOnce();

			earlier.resolve(snapshot(2, unconfiguredStatus));
			await inFlight;
			await vi.waitFor(() => expect(getRemoteSettings).toHaveBeenCalledTimes(2));
			telegram.syncWithSettings();
			expect(store.snapshot?.version).toBe(2);
			expect(telegram.changesPaused).toBe(true);
			expect(telegram.canSaveToken).toBe(false);

			later.resolve(snapshot(2, unconfiguredStatus));
			await vi.waitFor(() => expect(telegram.changesPaused).toBe(false));
			expect(telegram.tokenResult).toBeNull();
			expect(telegram.canSaveToken).toBe(true);
		});

		it('keeps the token guard across general snapshot replacements', async () => {
			const { store, telegram } = await unconfirmedSave();
			const current = store.snapshot!;
			const rollback = store.applyOptimisticSnapshot({
				...current,
				ui: { ...current.ui, pinnedInsertPosition: 'top' },
			});
			telegram.syncWithSettings();
			expect(store.snapshot).not.toBe(current);
			expect(telegram.changesPaused).toBe(true);
			rollback();
			store.applySnapshot(snapshot(1, unconfiguredStatus));
			store.applySnapshot(snapshot(2, unconfiguredStatus));
			telegram.syncWithSettings();
			expect(telegram.changesPaused).toBe(true);
			expect(telegram.tokenResult).toBeNull();
			expect(telegram.canSaveToken).toBe(false);
		});

		it('releases the token guard when a strictly newer Telegram revision arrives', async () => {
			const { store, telegram } = await unconfirmedSave();
			store.applySnapshot(snapshot(1, { ...unconfiguredStatus, revision: 2 }));
			expect(telegram.changesPaused).toBe(false);
			telegram.syncWithSettings();
			expect(telegram.token).toBe('');
			expect(telegram.tokenResult?.message).toContain('the entered token was discarded');
			telegram.token = 'synthetic-newer-token';
			expect(telegram.canSaveToken).toBe(true);
		});

		it('keeps the token guard when the post-failure settings refresh fails', async () => {
			vi.mocked(getRemoteSettings).mockRejectedValueOnce(new Error('Settings unavailable'));
			const { store, telegram } = await unconfirmedSave();
			await vi.waitFor(() => expect(store.error).toBe('Settings unavailable'));
			await settle();
			telegram.syncWithSettings();
			expect(telegram.changesPaused).toBe(true);
			expect(telegram.tokenResult).toBeNull();
			expect(telegram.canSaveToken).toBe(false);
			await telegram.saveToken();
			expect(saveTelegramBotToken).toHaveBeenCalledOnce();
		});

		it('discards the draft when the refresh after an unconfirmed save reports the token configured', async () => {
			const { store, telegram } = unconfiguredState();
			vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await telegram.saveToken();
			expect(telegram.canSaveToken).toBe(false);
			vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
				success: true,
				linkUrl: pairingUrl,
				linkId: 'synthetic-link-7',
				telegramRevision: 3,
				settings: snapshot(1, {
					pendingLink: true,
					pendingLinkId: 'synthetic-link-7',
					revision: 3,
				}),
			});
			store.applySnapshot(snapshot(1, { revision: 2 }));
			telegram.syncWithSettings();
			expect(telegram.changesPaused).toBe(false);
			expect(telegram.botAvailable).toBe(true);
			expect(telegram.token).toBe('');
			expect(telegram.canClearToken).toBe(false);
			await vi.waitFor(() => expect(telegram.operation).toBeNull());
			expect(telegram.canClearToken).toBe(true);
		});
	});

	it.each([
		['createLink', beginTelegramRecipientLink, {}],
		[
			'replaceLink',
			beginTelegramRecipientLink,
			{ pendingLink: true, pendingLinkId: 'synthetic-link-1' },
		],
		[
			'resolveLink',
			resolveTelegramRecipientLink,
			{ pendingLink: true, pendingLinkId: 'synthetic-link-1' },
		],
		['clearRecipient', clearTelegramRecipient, { recipientLinked: true }],
	] as const)(
		'pauses every Telegram change after an unconfirmed %s until settings reload',
		async (operation, request, status) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(snapshot(1, status));
			const telegram = new TelegramSettingsState(store);
			const refreshed = Promise.withResolvers<ReturnType<typeof snapshot>>();
			vi.mocked(getRemoteSettings).mockReturnValueOnce(refreshed.promise);
			vi.mocked(request).mockRejectedValueOnce(new TypeError('Failed to fetch'));
			await telegram[operation]();
			expect(request).toHaveBeenCalledOnce();
			expect(telegram.changesPaused).toBe(true);
			expect(telegram.canChange).toBe(false);
			await telegram[operation]();
			await telegram.clearToken();
			await telegram.persistEnabled(true);
			expect(updateRemoteSettings).not.toHaveBeenCalled();
			expect(request).toHaveBeenCalledOnce();
			expect(clearTelegramBotToken).not.toHaveBeenCalled();

			refreshed.resolve(snapshot(1, status));
			await vi.waitFor(() => expect(telegram.canChange).toBe(true));
		},
	);

	it('keeps an unconfirmed change paused for a panel mounted after the failure', async () => {
		const { store, telegram } = await linkedState();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof clearTelegramBotToken>>>();
		vi.mocked(clearTelegramBotToken).mockReturnValueOnce(pending.promise);
		const clearing = telegram.clearToken();
		telegram.dispose();
		pending.reject(new TypeError('Failed to fetch'));
		await clearing;

		const reopened = new TelegramSettingsState(store);
		reopened.syncWithSettings();
		expect(reopened.changesPaused).toBe(true);
		await reopened.clearToken();
		await reopened.replaceLink();
		expect(clearTelegramBotToken).toHaveBeenCalledOnce();
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
	});

	it('creates the automatic link once a paused panel resumes', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { revision: 1 }));
		store.reconcileUnknownTelegramOutcome();
		const telegram = new TelegramSettingsState(store);
		telegram.syncWithSettings();
		expect(beginTelegramRecipientLink).not.toHaveBeenCalled();
		vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
			success: true,
			linkUrl: pairingUrl,
			linkId: 'synthetic-link-8',
			telegramRevision: 3,
			settings: snapshot(1, { pendingLink: true, pendingLinkId: 'synthetic-link-8', revision: 3 }),
		});
		store.applySnapshot(snapshot(1, { revision: 2 }));
		telegram.syncWithSettings();
		await vi.waitFor(() => expect(telegram.linkUrl).toBe(pairingUrl));
		expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
	});

	it('blocks token clearing after an unconfirmed clear until a newer settings snapshot arrives', async () => {
		const { store, telegram } = await linkedState();
		vi.mocked(clearTelegramBotToken).mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await telegram.clearToken();
		expect(telegram.tokenResult).toBeNull();
		expect(telegram.canClearToken).toBe(false);
		await telegram.clearToken();
		expect(clearTelegramBotToken).toHaveBeenCalledOnce();
		expect(getRemoteSettings).toHaveBeenCalledOnce();

		store.applySnapshot(
			snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-1', revision: 2 }),
		);
		telegram.syncWithSettings();
		expect(telegram.canClearToken).toBe(false);
		store.applySnapshot(snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-1' }));
		telegram.syncWithSettings();
		expect(telegram.canClearToken).toBe(true);
		vi.mocked(clearTelegramBotToken).mockResolvedValueOnce({
			success: true,
			telegramRevision: 4,
			settings: snapshot(4, { botTokenAvailable: false }),
		});
		await telegram.clearToken();
		expect(clearTelegramBotToken).toHaveBeenCalledTimes(2);
	});

	it('offers repair instead of delivery while the saved token cannot be read', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(3, { recipientLinked: true }));
		const telegram = new TelegramSettingsState(store);
		expect(telegram.canToggle).toBe(true);
		telegram.token = 'synthetic-token';
		expect(telegram.canSaveToken).toBe(false);
		vi.mocked(updateRemoteSettings).mockRejectedValueOnce(
			new ApiError(409, 'Save it again.', 'NOTIFICATION_CREDENTIAL_UNREADABLE'),
		);
		vi.mocked(getRemoteSettings).mockResolvedValueOnce(
			snapshot(3, { recipientLinked: true, botTokenUnreadable: true }),
		);
		await telegram.persistEnabled(true);
		await vi.waitFor(() => expect(telegram.tokenUnreadable).toBe(true));
		expect(telegram.enabledResult).toMatchObject({
			ok: false,
			message: expect.stringContaining('Save it again.'),
		});
		expect(telegram.changesPaused).toBe(false);
		expect(telegram.ready).toBe(false);
		expect(telegram.canToggle).toBe(false);
		expect(telegram.canClearToken).toBe(true);
		telegram.syncWithSettings();
		expect(telegram.token).toBe('synthetic-token');
		expect(telegram.canSaveToken).toBe(true);
		expect(telegram.canTestToken).toBe(false);
		await telegram.testToken();
		expect(testTelegramBotToken).not.toHaveBeenCalled();
		telegram.token = '';
		expect(telegram.canTestToken).toBe(true);
		telegram.token = 'synthetic-token';
		vi.mocked(saveTelegramBotToken).mockResolvedValueOnce({
			success: true,
			telegramRevision: 4,
			settings: snapshot(4),
		});
		await telegram.saveToken();
		expect(saveTelegramBotToken).toHaveBeenCalledExactlyOnceWith('synthetic-token', 3);
		expect(telegram.tokenUsable).toBe(true);
		expect(telegram.enabledResult).toBeNull();
	});

	it('discards a repair draft once a restored older configuration is shown', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(7, { botTokenUnreadable: true }));
		const telegram = new TelegramSettingsState(store);
		telegram.token = 'synthetic-repair';
		vi.mocked(getRemoteSettings).mockResolvedValueOnce(snapshot(5, { botTokenAvailable: false }));
		await store.refreshLatest();
		telegram.syncWithSettings();
		expect(telegram.token).toBe('');
		telegram.token = 'synthetic-replacement';
		vi.mocked(saveTelegramBotToken).mockResolvedValueOnce({
			success: true,
			telegramRevision: 6,
			settings: snapshot(6),
		});
		await telegram.saveToken();
		expect(saveTelegramBotToken).toHaveBeenCalledExactlyOnceWith('synthetic-replacement', 5);
	});

	it('discards a repair draft once a newer configuration without a usable token is shown', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(3, { botTokenUnreadable: true }));
		const telegram = new TelegramSettingsState(store);
		telegram.token = 'synthetic-repair';
		telegram.syncWithSettings();
		expect(telegram.token).toBe('synthetic-repair');
		store.applyBroadcast(snapshot(4, { botTokenAvailable: false }));
		vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(
			new ApiError(409, 'Telegram settings changed. Try again.', 'NOTIFICATION_SETTINGS_CHANGED'),
		);
		await telegram.saveToken();
		expect(saveTelegramBotToken).toHaveBeenCalledExactlyOnceWith('synthetic-repair', 3);
		telegram.syncWithSettings();
		expect(telegram.token).toBe('');
		expect(telegram.canSaveToken).toBe(false);
		expect(telegram.tokenResult?.ok).toBe(false);
	});

	it('shows and can turn off an enabled preference while the token is unreadable', async () => {
		const store = new RemoteSettingsStore();
		const at = (version: number, enabled: boolean) => ({
			...snapshot(version, { recipientLinked: true, revision: 1, botTokenUnreadable: true }),
			ui: { notifications: { telegram: { enabled } } },
		});
		store.applySnapshot(at(1, true));
		const telegram = new TelegramSettingsState(store);
		expect(telegram.ready).toBe(false);
		expect(telegram.active).toBe(true);
		expect(telegram.canToggle).toBe(true);
		vi.mocked(updateRemoteSettings).mockResolvedValueOnce({
			success: true,
			settings: at(2, false),
		});
		await telegram.persistEnabled(false);
		expect(telegram.active).toBe(false);
		expect(telegram.canToggle).toBe(false);
		await telegram.persistEnabled(true);
		expect(updateRemoteSettings).toHaveBeenCalledOnce();
	});

	it('does not confirm a clear that newer settings already superseded', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { recipientLinked: true }));
		const telegram = new TelegramSettingsState(store);
		const reply = Promise.withResolvers<Awaited<ReturnType<typeof clearTelegramBotToken>>>();
		vi.mocked(clearTelegramBotToken).mockReturnValueOnce(reply.promise);
		const clearing = telegram.clearToken();
		store.applyBroadcast(snapshot(3, { recipientLinked: true }));
		reply.resolve({
			success: true,
			telegramRevision: 2,
			settings: snapshot(2, { botTokenAvailable: false }),
		});
		await clearing;
		expect(telegram.botAvailable).toBe(true);
		expect(telegram.tokenResult).toBeNull();
	});

	it('does not confirm a clear whose reply already shows a later configuration', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { recipientLinked: true }));
		const telegram = new TelegramSettingsState(store);
		vi.mocked(clearTelegramBotToken).mockResolvedValueOnce({
			success: true,
			telegramRevision: 2,
			settings: snapshot(3, { botUsername: 'other_bot', recipientLinked: true }),
		});
		await telegram.clearToken();
		expect(telegram.botAvailable).toBe(true);
		expect(telegram.tokenResult).toBeNull();
	});

	it.each(['success', 'failure'] as const)(
		'publishes no %s of a change that settles after the session ends',
		async (outcome) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(snapshot(1, { recipientLinked: true }));
			const telegram = new TelegramSettingsState(store);
			const reply = Promise.withResolvers<Awaited<ReturnType<typeof clearTelegramBotToken>>>();
			vi.mocked(clearTelegramBotToken).mockReturnValueOnce(reply.promise);
			const clearing = telegram.clearToken();
			telegram.discardCredentials();
			if (outcome === 'success')
				reply.resolve({
					success: true,
					telegramRevision: 2,
					settings: snapshot(2, { botTokenAvailable: false }),
				});
			else reply.reject(new ApiError(400, 'Synthetic failure', 'VALIDATION_FAILED'));
			await clearing;
			expect(telegram.tokenResult).toBeNull();
			expect(telegram.operation).toBeNull();
		},
	);

	it('does not show a rejected token against a bot configured meanwhile', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { botTokenAvailable: false }));
		const telegram = new TelegramSettingsState(store);
		telegram.token = 'synthetic-token';
		const rejected = () =>
			new ApiError(400, 'Telegram token test failed', 'telegram_token_test_failed');
		vi.mocked(saveTelegramBotToken).mockRejectedValueOnce(rejected());
		await telegram.saveToken();
		expect(telegram.tokenResult?.ok).toBe(false);
		const reply = Promise.withResolvers<Awaited<ReturnType<typeof saveTelegramBotToken>>>();
		vi.mocked(saveTelegramBotToken).mockReturnValueOnce(reply.promise);
		const saving = telegram.saveToken();
		store.applyBroadcast(snapshot(2, { botUsername: 'other_bot', recipientLinked: true }));
		reply.reject(rejected());
		await saving;
		expect(telegram.tokenResult).toBeNull();
		expect(telegram.operation).toBeNull();
	});

	it('clears every shown result when the session ends', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { recipientLinked: true }));
		const telegram = new TelegramSettingsState(store);
		vi.mocked(clearTelegramRecipient).mockRejectedValueOnce(
			new ApiError(400, 'Synthetic failure', 'VALIDATION_FAILED'),
		);
		vi.mocked(clearTelegramBotToken).mockRejectedValueOnce(
			new ApiError(400, 'Synthetic failure', 'VALIDATION_FAILED'),
		);
		vi.mocked(updateRemoteSettings).mockRejectedValueOnce(
			new ApiError(400, 'Synthetic failure', 'VALIDATION_FAILED'),
		);
		await telegram.clearRecipient();
		await telegram.clearToken();
		await telegram.persistEnabled(true);
		const slots = ['recipientResult', 'tokenResult', 'enabledResult'] as const;
		for (const slot of slots) expect(telegram[slot]?.ok).toBe(false);
		telegram.discardCredentials();
		for (const slot of slots) expect(telegram[slot]).toBeNull();
	});

	it('drops the confirmation of a clear once a new bot is configured', async () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { recipientLinked: true }));
		const telegram = new TelegramSettingsState(store);
		vi.mocked(clearTelegramBotToken).mockResolvedValueOnce({
			success: true,
			telegramRevision: 2,
			settings: snapshot(2, { botTokenAvailable: false }),
		});
		await telegram.clearToken();
		expect(telegram.tokenResult?.ok).toBe(true);
		store.applyBroadcast(snapshot(3, { recipientLinked: true }));
		expect(telegram.tokenResult).toBeNull();
	});

	it('does not start a recipient link with an unreadable token', () => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { botTokenUnreadable: true }));
		new TelegramSettingsState(store).syncWithSettings();
		expect(beginTelegramRecipientLink).not.toHaveBeenCalled();
	});

	it('keeps the warning and token fence while the refreshed status reports storage unavailable', async () => {
		const { store, telegram } = await linkedState();
		store.applySnapshot(snapshot(3, { recipientLinked: true, revision: 4 }));
		telegram.syncWithSettings();
		expect(telegram.ready).toBe(true);
		const refreshed = Promise.withResolvers<ReturnType<typeof snapshot>>();
		vi.mocked(getRemoteSettings).mockReturnValueOnce(refreshed.promise);
		vi.mocked(clearTelegramBotToken).mockRejectedValueOnce(
			new ApiError(503, 'Storage unavailable', 'NOTIFICATION_STORAGE_UNAVAILABLE'),
		);
		await telegram.clearToken();
		expect(telegram.tokenResult).toBeNull();

		refreshed.resolve(
			snapshot(4, { recipientLinked: true, revision: 4, storageUnavailable: true }),
		);
		await vi.waitFor(() => expect(store.snapshot?.version).toBe(4));
		await new Promise((resolve) => setTimeout(resolve, 0));
		telegram.syncWithSettings();
		expect(telegram.storageUnavailable).toBe(true);
		expect(telegram.changesPaused).toBe(true);
		expect(telegram.tokenResult).toBeNull();
		expect(telegram.canClearToken).toBe(false);
		expect(telegram.ready).toBe(false);
		expect(telegram.active).toBe(false);
		await telegram.clearToken();
		expect(clearTelegramBotToken).toHaveBeenCalledOnce();

		store.applySnapshot(
			snapshot(5, { botTokenAvailable: false, recipientLinked: false, revision: 5 }),
		);
		telegram.syncWithSettings();
		expect(telegram.storageUnavailable).toBe(false);
		expect(telegram.changesPaused).toBe(false);
		expect(telegram.tokenResult).toBeNull();
	});

	it.each([
		[
			'persistEnabled',
			updateRemoteSettings,
			[{ ui: { notifications: { telegram: { enabled: true } } }, expectedTelegramRevision: 1 }],
			{ recipientLinked: true },
		],
		['createLink', beginTelegramRecipientLink, [1], {}],
		['clearRecipient', clearTelegramRecipient, [1], { recipientLinked: true }],
		[
			'resolveLink',
			resolveTelegramRecipientLink,
			['synthetic-link-1'],
			{ pendingLink: true, pendingLinkId: 'synthetic-link-1' },
		],
	] as const)(
		'sends the shown configuration with %s and refreshes when it is outdated',
		async (operation, request, expected, status) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(snapshot(1, status));
			const telegram = new TelegramSettingsState(store);
			vi.mocked(getRemoteSettings).mockResolvedValueOnce(
				snapshot(4, { botUsername: 'other_bot', recipientLinked: true }),
			);
			vi.mocked(request).mockRejectedValueOnce(
				new ApiError(
					409,
					'Telegram settings changed. Try again.',
					operation === 'resolveLink' ? 'telegram_link_changed' : 'NOTIFICATION_SETTINGS_CHANGED',
				),
			);
			await (operation === 'persistEnabled'
				? telegram.persistEnabled(true)
				: telegram[operation]());
			expect(request).toHaveBeenCalledExactlyOnceWith(...expected);
			expect(telegram.changesPaused).toBe(false);
			await vi.waitFor(() => expect(store.snapshot?.telegram.botUsername).toBe('other_bot'));
		},
	);

	it.each([
		['a lost response', new TypeError('Failed to fetch'), null],
		['an intermediary failure', new ApiError(502, 'Bad Gateway'), null],
		['a server failure', new ApiError(500, 'Disk failure', 'INTERNAL_ERROR'), 'Disk failure'],
	])(
		'reads the settings again after a notification toggle ends in %s',
		async (_case, failure, message) => {
			const store = new RemoteSettingsStore();
			store.applySnapshot(snapshot(1, { recipientLinked: true }));
			const telegram = new TelegramSettingsState(store);
			const refreshed = Promise.withResolvers<ReturnType<typeof snapshot>>();
			vi.mocked(getRemoteSettings).mockReturnValueOnce(refreshed.promise);
			vi.mocked(updateRemoteSettings).mockRejectedValueOnce(failure);
			await telegram.persistEnabled(true);
			expect(getRemoteSettings).toHaveBeenCalledExactlyOnceWith({ telegramSettled: true });
			expect(telegram.active).toBe(false);
			store.applySnapshot(snapshot(2, { recipientLinked: true }));
			expect(telegram.changesPaused).toBe(true);
			await telegram.persistEnabled(true);
			expect(updateRemoteSettings).toHaveBeenCalledOnce();

			refreshed.resolve(
				makeRemoteSettingsSnapshot({
					version: 3,
					ui: { notifications: { telegram: { enabled: true } } },
					telegram: { ...configured, revision: 2, recipientLinked: true },
				}),
			);
			await vi.waitFor(() => expect(telegram.changesPaused).toBe(false));
			expect(telegram.active).toBe(true);
			if (message) expect(telegram.enabledResult?.message).toContain(message);
			else expect(telegram.enabledResult).toBeNull();
		},
	);

	describe('probe results', () => {
		const probes = {
			testToken: {
				slot: 'tokenResult',
				begin() {
					const reply = Promise.withResolvers<Awaited<ReturnType<typeof testTelegramBotToken>>>();
					vi.mocked(testTelegramBotToken).mockReturnValueOnce(reply.promise);
					const bot = { id: 1, username: 'synthetic_bot', firstName: 'Synthetic' };
					return { succeed: () => reply.resolve({ success: true, bot }), fail: reply.reject };
				},
			},
			sendTest: {
				slot: 'testMessageResult',
				begin() {
					const reply = Promise.withResolvers<Awaited<ReturnType<typeof sendTelegramTest>>>();
					vi.mocked(sendTelegramTest).mockReturnValueOnce(reply.promise);
					return { succeed: () => reply.resolve({ success: true }), fail: reply.reject };
				},
			},
		} as const;

		function linked() {
			const store = new RemoteSettingsStore();
			store.applySnapshot(snapshot(1, { recipientLinked: true }));
			return { store, telegram: new TelegramSettingsState(store) };
		}

		it.each([
			['testToken', 'success'],
			['testToken', 'failure'],
			['sendTest', 'success'],
			['sendTest', 'failure'],
		] as const)(
			'hides a %s %s that belongs to a replaced configuration',
			async (operation, outcome) => {
				const { store, telegram } = linked();
				const { begin, slot } = probes[operation];
				const reply = begin();
				const probing = telegram[operation]();
				store.applySnapshot(snapshot(2, { recipientLinked: true, botUsername: 'other_bot' }));
				if (outcome === 'success') reply.succeed();
				else reply.fail(new ApiError(400, 'Synthetic failure', 'telegram_token_test_failed'));
				await probing;
				expect(telegram[slot]).toBeNull();
				expect(telegram.operation).toBeNull();
			},
		);

		it.each(['testToken', 'sendTest'] as const)(
			'explains a %s refused because another device changed the configuration',
			async (operation) => {
				const { telegram } = linked();
				const request = vi.mocked<(revision: number) => Promise<unknown>>(
					operation === 'testToken' ? testTelegramBotToken : sendTelegramTest,
				);
				const { slot } = probes[operation];
				request.mockRejectedValueOnce(
					new ApiError(
						409,
						'Telegram settings changed. Try again.',
						'NOTIFICATION_SETTINGS_CHANGED',
					),
				);
				vi.mocked(getRemoteSettings).mockResolvedValueOnce(
					snapshot(2, { recipientLinked: true, recipientUsername: 'other_recipient' }),
				);
				await telegram[operation]();
				expect(request).toHaveBeenLastCalledWith(1);
				await vi.waitFor(() => expect(telegram.linkedRecipientLabel).toBe('@other_recipient'));
				expect(telegram[slot]?.ok).toBe(false);
				expect(telegram[slot]?.message).toContain('Telegram settings changed. Try again.');
			},
		);

		it.each(['testToken', 'sendTest'] as const)(
			'clears a shown %s result once the configuration changes or the session ends',
			async (operation) => {
				const { store, telegram } = linked();
				const { begin, slot } = probes[operation];
				const probe = async () => {
					const reply = begin();
					const probing = telegram[operation]();
					reply.succeed();
					await probing;
					expect(telegram[slot]?.ok).toBe(true);
				};
				await probe();
				store.applySnapshot(snapshot(2, { recipientLinked: true }));
				expect(telegram[slot]).toBeNull();
				await probe();
				telegram.discardCredentials();
				expect(telegram[slot]).toBeNull();
			},
		);
	});

	it.each([
		['reports an unreadable token after a failed test', false, true],
		['reports a repaired token after a successful test', true, false],
	] as const)('%s without waiting for a broadcast', async (_case, succeeds, unreadable) => {
		const store = new RemoteSettingsStore();
		store.applySnapshot(snapshot(1, { recipientLinked: true, botTokenUnreadable: !unreadable }));
		const telegram = new TelegramSettingsState(store);
		if (succeeds)
			vi.mocked(testTelegramBotToken).mockResolvedValueOnce({
				success: true,
				bot: { id: 1, username: 'synthetic_bot', firstName: 'Synthetic' },
			});
		else
			vi.mocked(testTelegramBotToken).mockRejectedValueOnce(
				new ApiError(400, 'Synthetic failure', 'telegram_token_test_failed'),
			);
		vi.mocked(getRemoteSettings).mockResolvedValueOnce(
			snapshot(1, { recipientLinked: true, botTokenUnreadable: unreadable }),
		);
		expect(telegram.tokenUnreadable).toBe(!unreadable);
		await telegram.testToken();
		await vi.waitFor(() => expect(telegram.tokenUnreadable).toBe(unreadable));
		expect(telegram.tokenResult?.ok).toBe(succeeds);
	});

	describe('after reopening between link creation and resolution', () => {
		async function reopenedState() {
			const { store, telegram } = await linkedState();
			telegram.dispose();
			const reopened = new TelegramSettingsState(store);
			reopened.syncWithSettings();
			return { store, reopened };
		}

		it('resumes the pending link without creating another one', async () => {
			const { reopened } = await reopenedState();
			reopened.syncWithSettings();
			expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
			expect(reopened.operation).toBeNull();
			expect(reopened.linkPending).toBe(true);
			expect(reopened.linkUrl).toBeNull();
			await reopened.createLink();
			expect(beginTelegramRecipientLink).toHaveBeenCalledOnce();
		});

		it('checks for the start message without the pairing URL', async () => {
			const { reopened } = await reopenedState();
			vi.mocked(resolveTelegramRecipientLink).mockResolvedValueOnce({
				success: true,
				telegramRevision: 3,
				settings: snapshot(3, { recipientLinked: true, recipientUsername: 'synthetic_user' }),
			});
			await reopened.resolveLink();
			expect(resolveTelegramRecipientLink).toHaveBeenCalledExactlyOnceWith('synthetic-link-1');
			expect(beginTelegramRecipientLink).toHaveBeenCalledExactlyOnceWith(1);
			expect(reopened.recipientLinked).toBe(true);
			expect(reopened.recipientResult).toEqual({ ok: true, message: 'Recipient linked.' });
		});

		it('replaces the pending link only on explicit request', async () => {
			const { reopened } = await reopenedState();
			const replacementUrl = 'https://t.me/synthetic_bot?start=synthetic-replacement';
			vi.mocked(beginTelegramRecipientLink).mockResolvedValueOnce({
				success: true,
				linkUrl: replacementUrl,
				linkId: 'synthetic-link-6',
				telegramRevision: 3,
				settings: snapshot(3, { pendingLink: true, pendingLinkId: 'synthetic-link-6' }),
			});
			await reopened.replaceLink();
			expect(beginTelegramRecipientLink).toHaveBeenCalledTimes(2);
			expect(reopened.linkUrl).toBe(replacementUrl);
			expect(resolveTelegramRecipientLink).not.toHaveBeenCalled();
		});
	});
});
