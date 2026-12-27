import { ApiError } from '$lib/api/client.js';
import {
	clearPreambleData,
	deletePreambleData,
	readPreambleData,
	setPreambleData,
} from '$lib/api/preamble-data.js';
import * as m from '$lib/paraglide/messages.js';
import { errorMessage } from '$lib/utils/error-message.js';
import type {
	PreambleDataEntry,
	PreambleDataResponse,
	PreambleDataValue,
} from '$shared/preamble-data';

const API = {
	read: readPreambleData,
	set: setPreambleData,
	remove: deletePreambleData,
	clear: clearPreambleData,
};

export function preambleDataPreview(value: PreambleDataValue): string {
	return value.text.slice(0, 300).replace(/\s+/gu, ' ');
}

function isChanged(error: unknown): boolean {
	return error instanceof ApiError && error.errorCode === 'PREAMBLE_DATA_CHANGED';
}

function sameValue(left: PreambleDataValue | null, right: PreambleDataValue): boolean {
	return left?.type === right.type && left.text === right.text;
}

export class PreambleStorageDraft {
	key = $state('');
	type = $state<PreambleDataValue['type']>('text');
	text = $state('');
	error = $state<string | null>(null);
	conflict = $state.raw<{ current: PreambleDataValue | null } | null>(null);

	constructor(readonly original: PreambleDataEntry | null) {
		if (!original) return;
		this.key = original.key;
		this.type = original.value.type;
		this.text = original.value.text;
	}

	get value(): PreambleDataValue {
		return { type: this.type, text: this.text };
	}

	get hasChanges(): boolean {
		return !this.original || !sameValue(this.original.value, this.value);
	}
}

export class PreambleStorageState {
	data = $state.raw<PreambleDataResponse | null>(null);
	loading = $state(false);
	loadError = $state<string | null>(null);
	writing = $state(false);
	draft = $state.raw<PreambleStorageDraft | null>(null);
	deleteTarget = $state.raw<PreambleDataEntry | null>(null);
	clearTarget = $state.raw<{ revision: number | null } | null>(null);
	confirmError = $state<string | null>(null);

	constructor(
		private readonly id: string,
		private readonly api: typeof API = API,
	) {}

	get entries(): readonly PreambleDataEntry[] {
		return this.data?.state === 'ready' ? this.data.entries : [];
	}

	get busy(): boolean {
		return this.loading || this.writing;
	}

	get keyError(): string | null {
		const draft = this.draft;
		if (!draft || draft.original || draft.conflict) return null;
		return this.#entry(draft.key) ? m.preamble_storage_key_exists() : null;
	}

	get canSave(): boolean {
		return (
			!this.busy &&
			!this.keyError &&
			this.draft !== null &&
			!this.draft.conflict &&
			this.draft.key !== '' &&
			this.draft.hasChanges
		);
	}

	async load(): Promise<void> {
		if (this.busy) return;
		this.loading = true;
		this.loadError = null;
		try {
			this.data = await this.api.read(this.id);
		} catch (error) {
			this.loadError = errorMessage(error);
		} finally {
			this.loading = false;
		}
	}

	add(): void {
		this.draft = new PreambleStorageDraft(null);
	}

	edit(entry: PreambleDataEntry): void {
		this.draft = new PreambleStorageDraft(entry);
	}

	leaveDraft(): void {
		if (!this.writing) this.draft = null;
	}

	async save(): Promise<void> {
		if (!this.draft || !this.canSave) return;
		await this.#saveDraft(this.draft, this.draft.original?.value ?? null);
	}

	async replaceCurrent(): Promise<void> {
		if (!this.draft?.conflict || this.busy) return;
		await this.#saveDraft(this.draft, this.draft.conflict.current);
	}

	askDelete(entry: PreambleDataEntry): void {
		this.confirmError = null;
		this.deleteTarget = entry;
	}

	askClear(): void {
		if (!this.data) return;
		this.confirmError = null;
		this.clearTarget = { revision: this.data.state === 'ready' ? this.data.revision : null };
	}

	leaveConfirmation(): void {
		if (this.writing) return;
		this.deleteTarget = null;
		this.clearTarget = null;
	}

	async confirmDelete(): Promise<void> {
		const target = this.deleteTarget;
		if (!target) return;
		await this.#confirm(
			() => this.api.remove({ id: this.id, key: target.key, expected: target.value }),
			() => {
				const current = this.#entry(target.key);
				this.deleteTarget = current;
				if (current) {
					this.confirmError = m.preamble_storage_delete_changed({
						value: preambleDataPreview(current.value),
					});
				}
			},
		);
	}

	async confirmClear(): Promise<void> {
		const target = this.clearTarget;
		if (!target) return;
		await this.#confirm(
			() => this.api.clear({ id: this.id, expectedRevision: target.revision }),
			() => {
				this.askClear();
				this.confirmError = m.preamble_storage_clear_changed();
			},
		);
	}

	#entry(key: string): PreambleDataEntry | null {
		return this.entries.find((entry) => entry.key === key) ?? null;
	}

	async #confirm(write: () => Promise<PreambleDataResponse>, askAgain: () => void): Promise<void> {
		if (this.busy) return;
		this.writing = true;
		this.confirmError = null;
		try {
			this.data = await write();
			this.deleteTarget = null;
			this.clearTarget = null;
		} catch (error) {
			if (!isChanged(error)) {
				this.confirmError = errorMessage(error);
				return;
			}
			const failure = await this.#readAgain();
			if (failure) this.confirmError = failure;
			else askAgain();
		} finally {
			this.writing = false;
		}
	}

	async #saveDraft(
		draft: PreambleStorageDraft,
		expected: PreambleDataValue | null,
	): Promise<void> {
		this.writing = true;
		draft.error = null;
		const value = draft.value;
		try {
			this.data = await this.api.set({ id: this.id, key: draft.key, value, expected });
			this.draft = null;
		} catch (error) {
			if (isChanged(error)) await this.#showConflict(draft, value);
			else draft.error = errorMessage(error);
		} finally {
			this.writing = false;
		}
	}

	async #showConflict(draft: PreambleStorageDraft, value: PreambleDataValue): Promise<void> {
		draft.error = await this.#readAgain();
		if (this.data?.state === 'unreadable') draft.error ??= this.data.error;
		if (draft.error) return;
		const current = this.#entry(draft.key)?.value ?? null;
		if (sameValue(current, value)) this.draft = null;
		else draft.conflict = { current };
	}

	async #readAgain(): Promise<string | null> {
		try {
			this.data = await this.api.read(this.id);
			return null;
		} catch (error) {
			return m.preamble_storage_reload_error({ detail: errorMessage(error) });
		}
	}
}
