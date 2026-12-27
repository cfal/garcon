import { untrack } from 'svelte';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import { ApiError, isControllerRefusal, isDefiniteMutationFailure, isIntermediaryResponse } from '$lib/api/client.js';
import {
	beginTelegramRecipientLink,
	clearTelegramBotToken,
	clearTelegramRecipient,
	resolveTelegramRecipientLink,
	saveTelegramBotToken,
	sendTelegramTest,
	testTelegramBotToken,
	updateRemoteSettings,
} from '$lib/api/settings.js';
import * as m from '$lib/paraglide/messages.js';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import { errorMessage } from '$lib/utils/error-message.js';

type Operation =
	| 'enable'
	| 'saveToken'
	| 'testToken'
	| 'clearToken'
	| 'createLink'
	| 'resolveLink'
	| 'clearRecipient'
	| 'sendTest';
type Result = { ok: boolean; message: string };
type ResultSlot = 'enabledResult' | 'tokenResult' | 'recipientResult' | 'testMessageResult';

const UNKNOWN_OUTCOME_CODES = [
	'NOTIFICATION_STORAGE_UNAVAILABLE',
	'NOTIFICATION_SETTINGS_REFRESH_REQUIRED',
];

const STALE_SETTINGS_CODES = [
	'NOTIFICATION_SETTINGS_CHANGED',
	'NOTIFICATION_CREDENTIAL_UNREADABLE',
	'telegram_link_changed',
];

function telegramErrorMessage(error: unknown): string {
	if (!(error instanceof ApiError))
		return errorMessage(error, m.settings_telegram_request_failed());
	const message =
		error.errorCode === 'telegram_token_test_failed'
			? m.settings_telegram_error_token_test_failed()
			: error.errorCode === 'telegram_bot_token_required'
				? m.settings_telegram_error_bot_token_required()
				: error.message;
	const detail = error.details ? `: ${error.details}` : '';
	const code = error.errorCode ? ` (${error.errorCode})` : '';
	return `${message}${detail}${code}`;
}

function isStaleSettingsFailure(error: unknown): boolean {
	return error instanceof ApiError && error.errorCode !== undefined && STALE_SETTINGS_CODES.includes(error.errorCode);
}

function isUnreadableTokenFailure(error: unknown): boolean {
	return error instanceof ApiError && error.errorCode === 'NOTIFICATION_CREDENTIAL_UNREADABLE';
}

function requestFailure(error: unknown): Result {
	return { ok: false, message: telegramErrorMessage(error) };
}

export class TelegramSettingsState {
	#disposed = false;
	#autoLinkAttemptKey: string | undefined;
	#credentialVersion = 0;
	#token = $state('');
	#draftRevision: number | null = null;
	operation = $state<Operation | null>(null);
	#results = $state.raw<Partial<Record<ResultSlot, { result: Result; shownRevision?: number }>>>({});
	#createdLink = $state.raw<{ url: string; id: string } | null>(null);

	#status = $derived.by(() => this.remoteSettings.snapshot?.telegram);
	botAvailable = $derived(this.#status?.botTokenAvailable === true);
	tokenUnreadable = $derived(this.botAvailable && this.#status?.botTokenUnreadable === true);
	tokenUsable = $derived(this.botAvailable && !this.tokenUnreadable);
	recipientLinked = $derived(this.#status?.recipientLinked === true);
	linkPending = $derived(this.#status?.pendingLink === true && !this.recipientLinked);
	linkUrl = $derived(
		this.linkPending && this.#createdLink !== null && this.#createdLink.id === this.#status?.pendingLinkId
			? this.#createdLink.url
			: null,
	);
	#revision = $derived(this.#status?.revision ?? 0);
	storageUnavailable = $derived(this.#status?.storageUnavailable === true);
	changesPaused = $derived.by(() => this.storageUnavailable || this.remoteSettings.telegramOutcomeUnknown);
	canChange = $derived(this.operation === null && !this.changesPaused);
	canSaveToken = $derived(this.canChange && !this.tokenUsable && this.token.trim() !== '');
	canTestToken = $derived(
		this.operation === null && this.botAvailable && (this.tokenUsable || this.token.trim() === ''),
	);
	canClearToken = $derived(this.canChange && this.botAvailable);
	ready = $derived(this.tokenUsable && this.recipientLinked && !this.storageUnavailable);
	active = $derived.by(() =>
		this.remoteSettings.snapshot?.ui?.notifications?.telegram?.enabled === true,
	);
	canToggle = $derived(this.canChange && (this.active || this.ready));
	linkedRecipientLabel = $derived(
		this.#status?.recipientUsername
			? `@${this.#status.recipientUsername}`
			: (this.#status?.recipientDisplayName ??
					(this.recipientLinked ? m.settings_telegram_linked_account() : '')),
	);

	get token(): string {
		return this.#token;
	}

	set token(value: string) {
		this.#token = value;
		if (value === '') this.#draftRevision = null;
		else if (this.#status) this.#draftRevision ??= this.#revision;
	}

	get enabledResult(): Result | null {
		return this.#shownResult('enabledResult');
	}

	get tokenResult(): Result | null {
		return this.#shownResult('tokenResult');
	}

	get recipientResult(): Result | null {
		return this.#shownResult('recipientResult');
	}

	get testMessageResult(): Result | null {
		return this.#shownResult('testMessageResult');
	}

	#shownResult(slot: ResultSlot): Result | null {
		const entry = this.#results[slot];
		if (!entry) return null;
		return entry.shownRevision === undefined || entry.shownRevision === this.#revision ? entry.result : null;
	}

	#setResult(slot: ResultSlot, result: Result | null, shownRevision?: number): void {
		this.#results = { ...this.#results, [slot]: result ? { result, shownRevision } : undefined };
	}

	constructor(
		private readonly remoteSettings: Pick<
			RemoteSettingsStore,
			'snapshot' | 'applySnapshot' | 'telegramOutcomeUnknown' | 'reconcileUnknownTelegramOutcome' | 'reconcileUnknownTelegramToggle' | 'refreshLatest'
		>,
	) {}

	dispose(): void {
		this.#disposed = true;
		this.discardCredentials();
	}

	discardCredentials(): void {
		this.#credentialVersion++;
		this.#createdLink = null;
		this.token = '';
		this.#results = {};
	}

	syncWithSettings(): void {
		if (!this.linkPending || this.#createdLink?.id !== this.#status?.pendingLinkId) this.#createdLink = null;
		if (!this.tokenUsable) {
			this.#autoLinkAttemptKey = undefined;
			const revision = this.#revision;
			untrack(() => this.#discardOutdatedDraft(revision));
			return;
		}
		this.token = '';
		this.#autoLink();
	}

	#discardOutdatedDraft(revision: number): void {
		if (this.token === '' || !this.#status) return;
		this.#draftRevision ??= revision;
		if (this.#draftRevision === revision) return;
		this.token = '';
		if (this.operation === null)
			this.#setResult('tokenResult', { ok: false, message: m.settings_telegram_token_draft_discarded() });
	}

	#autoLink(): void {
		if (this.recipientLinked || this.linkPending || !this.canChange) return;
		const key = this.#status?.botUsername ?? 'configured';
		if (key === this.#autoLinkAttemptKey) return;
		this.#autoLinkAttemptKey = key;
		untrack(() => void this.createLink());
	}

	async persistEnabled(enabled: boolean): Promise<void> {
		if (!this.canToggle || (enabled && !this.ready)) return;
		const expectedTelegramRevision = this.#revision;
		const version = this.#credentialVersion;
		await this.#run(
			'enable',
			'enabledResult',
			async () => {
				const response = await updateRemoteSettings({
					ui: { notifications: { telegram: { enabled } } },
					expectedTelegramRevision,
				});
				this.remoteSettings.applySnapshot(response.settings);
			},
			undefined,
			(error) => {
				const result = this.#toggleFailure(error);
				if (!result || !isUnreadableTokenFailure(error)) return result;
				if (!this.#disposed && version === this.#credentialVersion)
					this.#setResult('enabledResult', result, expectedTelegramRevision);
				return null;
			},
		);
	}

	async saveToken(): Promise<void> {
		if (!this.canSaveToken) return;
		const token = this.token.trim();
		const revision = this.#draftRevision ?? this.#revision;
		await this.#runMutation(
			'saveToken',
			'tokenResult',
			() => saveTelegramBotToken(token, revision),
			() => {
				this.token = '';
				this.#setResult('recipientResult', null);
			},
		);
	}

	async testToken(): Promise<void> {
		if (!this.canTestToken) return;
		const revision = this.#revision;
		await this.#runProbe('testToken', 'tokenResult', () => testTelegramBotToken(revision), (response) => ({
			ok: true,
			message: m.settings_telegram_token_valid_for({ username: `@${response.bot.username}` }),
		}));
	}

	async clearToken(): Promise<void> {
		if (!this.canClearToken) return;
		const revision = this.#revision;
		await this.#runMutation(
			'clearToken',
			'tokenResult',
			() => clearTelegramBotToken(revision),
			() => {
				this.#createdLink = null;
				this.token = '';
				this.#setResult('recipientResult', null);
				return { ok: true, message: m.settings_telegram_token_cleared() };
			},
		);
	}

	async createLink(): Promise<void> {
		if (!this.canChange || !this.tokenUsable || this.recipientLinked || this.linkPending) return;
		await this.#beginLink();
	}

	async replaceLink(): Promise<void> {
		if (!this.canChange || !this.tokenUsable || !this.linkPending) return;
		await this.#beginLink();
	}

	#beginLink(): Promise<void> {
		const version = this.#credentialVersion;
		const revision = this.#revision;
		return this.#runMutation(
			'createLink',
			'recipientResult',
			() => {
				this.#createdLink = null;
				return beginTelegramRecipientLink(revision);
			},
			(response) => {
				if (version === this.#credentialVersion)
					this.#createdLink = { url: response.linkUrl, id: response.linkId };
			},
		);
	}

	async resolveLink(): Promise<void> {
		if (!this.canChange || !this.linkPending) return;
		const attemptedLinkId = this.#status?.pendingLinkId;
		await this.#runMutation('resolveLink', 'recipientResult', () => resolveTelegramRecipientLink(attemptedLinkId), (response) => {
			if (!this.linkPending) this.#createdLink = null;
			return response.success
				? { ok: true, message: m.settings_telegram_recipient_linked() }
				: { ok: false, message: response.error ?? m.settings_telegram_link_not_found() };
		}, (error) => {
			if (
				error instanceof ApiError &&
				error.errorCode === 'telegram_link_changed' &&
				this.#createdLink?.id === attemptedLinkId
			)
				this.#createdLink = null;
			return this.#mutationFailure(error);
		});
	}

	async clearRecipient(): Promise<void> {
		if (!this.canChange || (!this.recipientLinked && !this.linkPending)) return;
		const revision = this.#revision;
		await this.#runMutation('clearRecipient', 'recipientResult', () => clearTelegramRecipient(revision), () => {
			this.#createdLink = null;
			return { ok: true, message: m.settings_telegram_recipient_cleared() };
		});
	}

	async sendTest(): Promise<void> {
		if (!this.ready) return;
		const revision = this.#revision;
		await this.#runProbe('sendTest', 'testMessageResult', () => sendTelegramTest(revision), (response) => response.success
			? { ok: true, message: m.settings_telegram_test_sent() }
			: { ok: false, message: response.error ?? m.settings_telegram_send_failed() });
	}

	async #runProbe<T>(
		operation: Operation,
		slot: ResultSlot,
		request: () => Promise<T>,
		describe: (response: T) => Result,
	): Promise<void> {
		const revision = this.#revision;
		const version = this.#credentialVersion;
		const publish = (result: Result) => {
			if (version === this.#credentialVersion) this.#setResult(slot, result, revision);
		};
		await this.#run(
			operation,
			slot,
			request,
			(response) => publish(describe(response)),
			(error) => {
				if (isStaleSettingsFailure(error)) return requestFailure(error);
				if (!this.#disposed) publish(requestFailure(error));
				return null;
			},
		);
		if (!this.#disposed) void this.remoteSettings.refreshLatest().catch(() => undefined);
	}

	#runMutation<T extends { settings: RemoteSettingsSnapshot; telegramRevision: number }>(
		operation: Operation,
		slot: ResultSlot,
		request: () => Promise<T>,
		complete: (response: T) => Result | void,
		failure: (error: unknown) => Result | null = this.#mutationFailure,
	): Promise<void> {
		const version = this.#credentialVersion;
		const revision = this.#revision;
		return this.#run(
			operation,
			slot,
			async () => {
				const response = await request();
				this.remoteSettings.applySnapshot(response.settings);
				return response;
			},
			(response) => {
				const result = complete(response);
				if (result && version === this.#credentialVersion)
					this.#setResult(slot, result, response.telegramRevision);
			},
			(error) => {
				const result = failure(error);
				if (!result || isStaleSettingsFailure(error)) return result;
				if (!this.#disposed && version === this.#credentialVersion) this.#setResult(slot, result, revision);
				return null;
			},
		);
	}

	#definiteFailure(error: unknown): Result {
		if (isStaleSettingsFailure(error))
			void this.remoteSettings.refreshLatest().catch(() => undefined);
		return requestFailure(error);
	}

	#toggleFailure(error: unknown): Result | null {
		if (isDefiniteMutationFailure(error, { clientErrorOnly: 'coded' })) return this.#definiteFailure(error);
		this.remoteSettings.reconcileUnknownTelegramToggle();
		return error instanceof ApiError && !isIntermediaryResponse(error) ? requestFailure(error) : null;
	}

	#mutationFailure = (error: unknown): Result | null => {
		if (isControllerRefusal(error, UNKNOWN_OUTCOME_CODES))
			return this.#definiteFailure(error);
		this.remoteSettings.reconcileUnknownTelegramOutcome();
		return null;
	};

	async #run<T>(
		operation: Operation,
		slot: ResultSlot,
		request: () => Promise<T>,
		publish?: (response: T) => void,
		failure: (error: unknown) => Result | null = requestFailure,
	): Promise<void> {
		if (this.#disposed || this.operation) return;
		const version = this.#credentialVersion;
		this.operation = operation;
		this.#setResult(slot, null);
		try {
			const response = await request();
			if (!this.#disposed) publish?.(response);
		} catch (error) {
			const result = failure(error);
			if (!this.#disposed && result && version === this.#credentialVersion) this.#setResult(slot, result);
		} finally {
			if (!this.#disposed) this.operation = null;
		}
	}
}
