import { untrack } from 'svelte';
import type { RemoteSettingsSnapshot, UpdateRemoteSettingsInput } from '$shared/settings';
import { getRemoteSettings, updateRemoteSettings } from '$lib/api/settings.js';

export type RemoteSettingsStatus = 'idle' | 'loading' | 'ready' | 'error';
type TelegramStatus = RemoteSettingsSnapshot['telegram'];

interface TelegramStatusAuthority {
	lowerRevision: boolean;
	storageRecovery: boolean;
	tokenReadability: boolean;
}

export class RemoteSettingsStore {
	status = $state<RemoteSettingsStatus>('idle');
	isRefreshing = $state(false);
	error = $state<string | null>(null);
	snapshot = $state<RemoteSettingsSnapshot | null>(null);
	loadedAt = $state<number | null>(null);

	#loadPromise: Promise<RemoteSettingsSnapshot> | null = null;
	#generalGeneration = 0;
	#tokenReadabilityChanges = 0;
	#unknownTelegramOutcome = $state.raw<{ revision: number } | null>(null);

	get telegramOutcomeUnknown(): boolean {
		return this.#unknownTelegramOutcome !== null;
	}

	get hasSnapshot(): boolean {
		return this.snapshot !== null;
	}

	async ensureLoaded(): Promise<RemoteSettingsSnapshot> {
		if (this.snapshot) return this.snapshot;
		return this.refresh({ initial: true });
	}

	async ensureLoadedInBackground(): Promise<void> {
		await untrack(() =>
			this.#runInBackground(() => {
				if (this.snapshot) return Promise.resolve(this.snapshot);
				return this.refresh({ initial: true });
			}),
		);
	}

	async refresh(options?: { initial?: boolean }): Promise<RemoteSettingsSnapshot> {
		if (this.#loadPromise) return this.#loadPromise;

		const initial = options?.initial === true || this.snapshot === null;
		if (initial) {
			this.status = 'loading';
		} else {
			this.isRefreshing = true;
		}
		this.error = null;
		const outcomeAtStart = this.#unknownTelegramOutcome;
		const unavailableAtStart = this.snapshot?.telegram.storageUnavailable === true;
		const readabilityAtStart = this.#tokenReadabilityChanges;
		const revisionAtStart = telegramRevision(this.snapshot?.telegram);

		this.#loadPromise = (async () => {
			try {
				const settings = await getRemoteSettings({ telegramSettled: outcomeAtStart !== null });
				const applied = this.#reconcile(settings, {
					lowerRevision: telegramRevision(this.snapshot?.telegram) === revisionAtStart,
					storageRecovery: unavailableAtStart,
					tokenReadability: this.#tokenReadabilityChanges === readabilityAtStart,
				});
				if (this.#unknownTelegramOutcome === outcomeAtStart) this.#unknownTelegramOutcome = null;
				return applied;
			} catch (error) {
				const message = error instanceof Error ? error.message : 'Failed to load remote settings';
				this.error = message;
				if (!this.snapshot) {
					this.status = 'error';
				}
				throw error;
			} finally {
				this.isRefreshing = false;
				this.#loadPromise = null;
			}
		})();

		return this.#loadPromise;
	}

	async refreshInBackground(): Promise<void> {
		await untrack(() => this.#runInBackground(() => this.refresh()));
	}

	async refreshLatest(): Promise<RemoteSettingsSnapshot> {
		await this.#loadPromise?.catch(() => undefined);
		return this.refresh();
	}

	reconcileUnknownTelegramOutcome(): void {
		this.#reconcileTelegramAfter(telegramRevision(this.snapshot?.telegram));
	}

	reconcileUnknownTelegramToggle(): void {
		this.#reconcileTelegramAfter(Number.POSITIVE_INFINITY);
	}

	#reconcileTelegramAfter(revision: number): void {
		const outstanding = this.#unknownTelegramOutcome?.revision ?? 0;
		this.#unknownTelegramOutcome = { revision: Math.max(outstanding, revision) };
		void this.refreshLatest().catch(() => undefined);
	}

	async update(patch: UpdateRemoteSettingsInput): Promise<RemoteSettingsSnapshot> {
		this.error = null;
		const response = await updateRemoteSettings(patch);
		return this.applySnapshot(response.settings);
	}

	applySnapshot(snap: RemoteSettingsSnapshot): RemoteSettingsSnapshot {
		return this.#reconcile(snap, { lowerRevision: false, storageRecovery: false, tokenReadability: false });
	}

	applyBroadcast(snap: RemoteSettingsSnapshot): RemoteSettingsSnapshot {
		return this.#reconcile(snap, { lowerRevision: false, storageRecovery: false, tokenReadability: true });
	}

	#reconcile(snap: RemoteSettingsSnapshot, authority: TelegramStatusAuthority): RemoteSettingsSnapshot {
		const outcome = this.#unknownTelegramOutcome;
		if (outcome && telegramRevision(snap.telegram) > outcome.revision) this.#unknownTelegramOutcome = null;
		const current = this.snapshot;
		if (!current) {
			this.#generalGeneration += 1;
			return this.#publish(snap);
		}
		if (snap.version >= current.version) {
			if (snap.version > current.version) this.#generalGeneration += 1;
			const telegram = newestTelegram(current.telegram, snap.telegram, authority);
			return this.#publish(telegram === snap.telegram ? snap : { ...snap, telegram });
		}
		const telegram = newestTelegram(current.telegram, snap.telegram, authority);
		if (
			telegram !== current.telegram &&
			(telegramRevision(telegram) !== telegramRevision(current.telegram) ||
				telegram.storageUnavailable !== current.telegram.storageUnavailable ||
				telegram.botTokenUnreadable !== current.telegram.botTokenUnreadable ||
				telegram.pendingLink !== current.telegram.pendingLink)
		) {
			return this.#publish({ ...current, telegram });
		}
		return current;
	}

	applyOptimisticSnapshot(snap: RemoteSettingsSnapshot): () => void {
		const optimisticGeneration = this.#generalGeneration + 1;
		const previousSnapshot = this.snapshot;
		const previousStatus = this.status;
		const previousLoadedAt = this.loadedAt;
		const previousError = this.error;

		this.snapshot = previousSnapshot ? { ...snap, telegram: previousSnapshot.telegram } : snap;
		this.loadedAt = Date.now();
		this.status = 'ready';
		this.error = null;
		this.#generalGeneration = optimisticGeneration;

		return () => {
			if (this.#generalGeneration !== optimisticGeneration) return;
			const telegram = this.snapshot?.telegram;
			this.snapshot = previousSnapshot && telegram && previousSnapshot.telegram !== telegram
				? { ...previousSnapshot, telegram }
				: previousSnapshot;
			this.loadedAt = previousLoadedAt;
			this.status = previousStatus;
			this.error = previousError;
			this.#generalGeneration += 1;
		};
	}

	#publish(next: RemoteSettingsSnapshot): RemoteSettingsSnapshot {
		if (this.snapshot?.telegram.botTokenUnreadable !== next.telegram.botTokenUnreadable)
			this.#tokenReadabilityChanges += 1;
		this.snapshot = next;
		this.loadedAt = Date.now();
		this.status = 'ready';
		this.error = null;
		return next;
	}

	async #runInBackground(load: () => Promise<RemoteSettingsSnapshot>): Promise<void> {
		try {
			await load();
		} catch {
		}
	}
}

export function createRemoteSettingsStore(): RemoteSettingsStore {
	return new RemoteSettingsStore();
}

function telegramRevision(telegram: TelegramStatus | undefined): number {
	return telegram?.revision ?? 0;
}

function newestTelegram(
	current: TelegramStatus,
	incoming: TelegramStatus,
	authority: TelegramStatusAuthority,
): TelegramStatus {
	const difference = telegramRevision(incoming) - telegramRevision(current);
	if (difference !== 0) return difference > 0 || authority.lowerRevision ? incoming : current;
	const regainsStorage = current.storageUnavailable === true && incoming.storageUnavailable !== true;
	if (regainsStorage) return authority.storageRecovery ? incoming : current;
	const revivesExpiredLink = !current.pendingLink && incoming.pendingLink;
	const newest = revivesExpiredLink ? current : incoming;
	const readability = authority.tokenReadability ? incoming : current;
	return newest.botTokenUnreadable === readability.botTokenUnreadable
		? newest
		: { ...newest, botTokenUnreadable: readability.botTokenUnreadable };
}
