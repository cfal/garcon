import { vi } from 'vitest';
import * as api from '$lib/api/preamble-data.js';
import { ApiError } from '$lib/api/client.js';
import type {
	ClearPreambleDataRequest,
	DeletePreambleDataRequest,
	PreambleDataEntry,
	PreambleDataResponse,
	PreambleDataValue,
	SetPreambleDataRequest,
} from '$shared/preamble-data';

const changed = () => new ApiError(409, 'Changed', 'PREAMBLE_DATA_CHANGED');

export function dataEntry(
	key: string,
	value: PreambleDataValue,
	chatId: string | null = null,
): PreambleDataEntry {
	return { key, value, bytes: value.text.length, updatedAt: '2029-01-01T00:00:00.000Z', chatId };
}

export class PreambleDataFake {
	constructor() {
		vi.spyOn(api, 'readPreambleData').mockImplementation(this.read);
		vi.spyOn(api, 'setPreambleData').mockImplementation(this.set);
		vi.spyOn(api, 'deletePreambleData').mockImplementation(this.remove);
		vi.spyOn(api, 'clearPreambleData').mockImplementation(this.clear);
	}

	revision = 1;
	unreadable: string | null = null;
	entries: PreambleDataEntry[] = [];

	#reply(): PreambleDataResponse {
		if (this.unreadable) return { state: 'unreadable', error: this.unreadable };
		const totalBytes = this.entries.reduce((sum, entry) => sum + entry.bytes, 0);
		return { state: 'ready', revision: this.revision, totalBytes, entries: [...this.entries] };
	}

	put(entry: PreambleDataEntry): void {
		this.entries = [...this.entries.filter(({ key }) => key !== entry.key), entry];
		this.revision += 1;
	}

	#check(key: string, expected: PreambleDataValue | null): void {
		const stored = this.entries.find((entry) => entry.key === key)?.value ?? null;
		if (JSON.stringify(stored) !== JSON.stringify(expected)) throw changed();
	}

	read = vi.fn(async (_id: string) => this.#reply());

	set = vi.fn(async ({ key, value, expected }: SetPreambleDataRequest) => {
		this.#check(key, expected);
		this.put(dataEntry(key, value));
		return this.#reply();
	});

	remove = vi.fn(async ({ key, expected }: DeletePreambleDataRequest) => {
		this.#check(key, expected);
		this.entries = this.entries.filter((entry) => entry.key !== key);
		this.revision += 1;
		return this.#reply();
	});

	clear = vi.fn(async ({ expectedRevision }: ClearPreambleDataRequest) => {
		if (expectedRevision !== (this.unreadable ? null : this.revision)) throw changed();
		this.unreadable = null;
		this.entries = [];
		this.revision += 1;
		return this.#reply();
	});
}
