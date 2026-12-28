import { ApiError } from '$lib/api/client.js';
import {
	clearPreambleData,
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
	original = $state.raw<PreambleDataEntry | null>(null);

	constructor(original: PreambleDataEntry | null) {
		this.original = original;
		if (!original) return;
		this.key = original.key;
		this.type = original.value.type;
		this.text = original.value.text;
	}

	get value(): PreambleDataValue {
		return { type: this.type, text: this.text };
	}

	get hasChanges(): boolean {
		return this.original ? !sameValue(this.original.value, this.value) : !!(this.key || this.text);
	}
}

export class PreambleStorageState {
	data = $state.raw<PreambleDataResponse | null>(null);
	loading = $state(false);
	loadError = $state<string | null>(null);
	writing = $state(false);
	draft = $state.raw<PreambleStorageDraft | null>(null);
	confirmation = $state.raw<PreambleDataEntry | { revision: number | null } | null>(null);
	confirmError = $state<string | null>(null);

	constructor(private readonly id: string) {}

	get entries(): readonly PreambleDataEntry[] {
		return this.data?.state === 'ready' ? this.data.entries : [];
	}

	get busy(): boolean {
		return this.loading || this.writing;
	}

	get keyError(): string | null {
		const draft = this.draft;
		if (!draft || draft.original) return null;
		return this.#entry(draft.key) ? m.preamble_storage_key_exists() : null;
	}

	get canSave(): boolean {
		return (
			!this.busy &&
			!this.keyError &&
			this.draft !== null &&
			this.draft.key !== '' &&
			this.draft.hasChanges
		);
	}

	async load(): Promise<void> {
		if (this.busy) return;
		this.loading = true;
		this.loadError = null;
		try {
			this.data = await readPreambleData(this.id);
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
		const draft = this.draft;
		const expected = draft.original?.value ?? null;
		this.writing = true;
		draft.error = null;
		const value = draft.value;
		try {
			this.data = await setPreambleData({ id: this.id, key: draft.key, value, expected });
			this.draft = null;
		} catch (error) {
			if (isChanged(error)) await this.#showConflict(draft, value);
			else draft.error = errorMessage(error);
		} finally {
			this.writing = false;
		}
	}

	askDelete(entry: PreambleDataEntry): void {
		this.confirmError = null;
		this.confirmation = entry;
	}

	askClear(): void {
		if (!this.data) return;
		this.confirmError = null;
		this.confirmation = { revision: this.data.state === 'ready' ? this.data.revision : null };
	}

	leaveConfirmation(): void {
		if (this.writing) return;
		this.confirmation = null;
	}

	#entry(key: string): PreambleDataEntry | null {
		return this.entries.find((entry) => entry.key === key) ?? null;
	}

	async confirm(): Promise<void> {
		const target = this.confirmation;
		if (!target || this.busy) return;
		this.writing = true;
		this.confirmError = null;
		try {
			this.data = 'key' in target
				? await setPreambleData({ id: this.id, key: target.key, value: null, expected: target.value })
				: await clearPreambleData({ id: this.id, expectedRevision: target.revision });
			this.confirmation = null;
		} catch (error) {
			this.confirmError = isChanged(error) ? await this.#readAgain() : errorMessage(error);
			if (this.confirmError !== null) return;
			if ('key' in target) {
				const current = this.#entry(target.key);
				this.confirmation = current;
				if (current) {
					this.confirmError = m.preamble_storage_delete_changed({
						value: preambleDataPreview(current.value),
					});
				}
			} else if (this.data?.state === 'ready' && this.data.entries.length === 0) {
				this.confirmation = null;
			} else {
				this.askClear();
				this.confirmError = m.preamble_storage_clear_changed();
			}
		} finally {
			this.writing = false;
		}
	}

	async #showConflict(draft: PreambleStorageDraft, value: PreambleDataValue): Promise<void> {
		draft.error = await this.#readAgain();
		if (this.data?.state === 'unreadable') draft.error ??= this.data.error;
		if (draft.error) return;
		draft.original = this.#entry(draft.key);
		const current = draft.original?.value;
		if (sameValue(current ?? null, value)) this.draft = null;
		else draft.error = current
			? m.preamble_storage_save_changed({
				type: current.type === 'json' ? m.preamble_storage_type_json() : m.preamble_storage_type_text(),
				value: preambleDataPreview(current),
			})
			: m.preamble_storage_save_deleted();
	}

	async #readAgain(): Promise<string | null> {
		try {
			this.data = await readPreambleData(this.id);
			return null;
		} catch (error) {
			return m.preamble_storage_reload_error({ detail: errorMessage(error) });
		}
	}
}
