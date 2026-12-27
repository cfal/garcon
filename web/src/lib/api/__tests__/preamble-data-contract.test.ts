import { afterEach, expect, it, vi } from 'vitest';
import * as client from '../client.js';
import {
	clearPreambleData,
	deletePreambleData,
	readPreambleData,
	setPreambleData,
} from '../preamble-data.js';

const id = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const reply = { state: 'ready', revision: 1, totalBytes: 0, entries: [] };
const value = { type: 'json', text: '9007199254740993' } as const;

afterEach(() => vi.restoreAllMocks());

it('reads and changes preamble data through its routes', async () => {
	const post = vi.spyOn(client, 'apiPost').mockResolvedValue(reply);
	const put = vi.spyOn(client, 'apiPut').mockResolvedValue(reply);
	const remove = vi.spyOn(client, 'apiDelete').mockResolvedValue(reply);

	await expect(readPreambleData(id)).resolves.toEqual(reply);
	expect(post).toHaveBeenLastCalledWith('/api/v1/preambles/data', { id });
	await setPreambleData({ id, key: 'limit', value, expected: null });
	expect(put).toHaveBeenCalledWith('/api/v1/preambles/data', {
		id,
		key: 'limit',
		value,
		expected: null,
	});
	await deletePreambleData({ id, key: 'limit', expected: value });
	expect(remove).toHaveBeenCalledWith('/api/v1/preambles/data', {
		id,
		key: 'limit',
		expected: value,
	});
	await clearPreambleData({ id, expectedRevision: null });
	expect(post).toHaveBeenLastCalledWith('/api/v1/preambles/data/clear', {
		id,
		expectedRevision: null,
	});
});

it('refuses a malformed reply', async () => {
	vi.spyOn(client, 'apiPost').mockResolvedValue({ state: 'ready' });
	await expect(readPreambleData(id)).rejects.toThrow('Invalid preamble data response');
});
