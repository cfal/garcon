import { beforeEach, describe, expect, it, vi } from 'vitest';
import * as client from '$lib/api/client.js';
import { clearPreambleData } from '$lib/api/preamble-data.js';
import type { PreambleDataValue } from '$shared/preamble-data';
import { PreambleStorageState } from '../preamble-storage-state.svelte.js';
import { PreambleDataFake, dataEntry } from './preamble-data-fake.js';

const ID = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const text = (value: string): PreambleDataValue => ({ type: 'text', text: value });
const json = (value: string): PreambleDataValue => ({ type: 'json', text: value });

it('clears the revision shown in the dialog', async () => {
	const remove = vi.spyOn(client, 'apiDelete').mockResolvedValue({
		state: 'ready', revision: 8, totalBytes: 0, entries: [],
	});
	await clearPreambleData({ id: ID, expectedRevision: 7 });
	expect(remove).toHaveBeenCalledWith('/api/v1/preambles/data', { id: ID, expectedRevision: 7 });
	remove.mockRestore();
});

describe('PreambleStorageState', () => {
	let server: PreambleDataFake;
	let storage: PreambleStorageState;

	beforeEach(async () => {
		server = new PreambleDataFake();
		server.entries = [dataEntry('greeting', text('Hello')), dataEntry('limit', json('1'))];
		storage = new PreambleStorageState(ID);
		await storage.load();
	});

	it('sends a large whole number exactly as typed', async () => {
		storage.edit(storage.entries[1]);
		storage.draft!.text = '9007199254740993';
		await storage.save();

		expect(server.set).toHaveBeenCalledWith({
			id: ID,
			key: 'limit',
			value: json('9007199254740993'),
			expected: json('1'),
		});
		expect(storage.draft).toBeNull();
	});

	it('adds a key as text or JSON and refuses one that exists', async () => {
		storage.add();
		expect(storage.canSave).toBe(false);
		storage.draft!.key = 'greeting';
		expect(storage.keyError).toBeTruthy();
		expect(storage.canSave).toBe(false);

		storage.draft!.key = 'models';
		storage.draft!.type = 'json';
		storage.draft!.text = '["small"]';
		await storage.save();

		expect(server.set).toHaveBeenCalledWith({
			id: ID,
			key: 'models',
			value: json('["small"]'),
			expected: null,
		});
	});

	it('does not save an unchanged value', () => {
		storage.edit(storage.entries[0]);
		expect(storage.canSave).toBe(false);
	});

	it('keeps the typed text when the controller refuses the value', async () => {
		server.set.mockRejectedValueOnce(
			new client.ApiError(400, 'Line 1: expected a value', 'PREAMBLE_VALIDATION_FAILED'),
		);
		storage.edit(storage.entries[1]);
		storage.draft!.text = '[1,';
		await storage.save();

		expect(storage.draft).toMatchObject({ text: '[1,', error: 'Line 1: expected a value' });
	});

	it('shows the current value after a conflict and replaces it only on request', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.put(dataEntry('greeting', text('From a chat')));
		await storage.save();

		expect(storage.draft?.text).toBe('Typed');
		expect(storage.draft?.error).toContain('From a chat');
		server.put(dataEntry('greeting', text('From a second chat')));
		await storage.save();
		expect(storage.draft?.error).toContain('From a second chat');

		await storage.save();
		expect(storage.draft).toBeNull();
		expect(server.entries.find(({ key }) => key === 'greeting')?.value).toEqual(text('Typed'));
	});

	it('shows the full stored JSON when only the last line changed', async () => {
		const prefix = '["' + 'a'.repeat(320) + '",\n  ';
		storage.edit(dataEntry('limit', json(prefix + '1]')));
		storage.draft!.text = prefix + '2]';
		const current = prefix + '3]';
		server.put(dataEntry('limit', json(current)));
		await storage.save();
		expect(storage.draft?.error).toContain(`Value stored now (JSON):\n${current}`);
		expect(storage.draft?.text).toBe(prefix + '2]');
	});

	it('stores the value again when the key was deleted meanwhile', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.entries = [];
		await storage.save();
		expect(storage.draft?.error).toContain('no longer exists');

		await storage.save();
		expect(server.set).toHaveBeenLastCalledWith(expect.objectContaining({ expected: null }));
		expect(storage.draft).toBeNull();
	});

	it('finishes when an earlier attempt already stored the same value', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.put(dataEntry('greeting', text('Typed')));
		await storage.save();
		expect(storage.draft).toBeNull();
	});

	it('keeps both JSON spellings when the write took effect but reported a conflict', async () => {
		storage.edit(storage.entries[1]);
		storage.draft!.text = '[1, 2]';
		server.set.mockImplementationOnce(async ({ key }) => {
			server.put(dataEntry(key, json('[1,2]')));
			throw new client.ApiError(409, 'Read it again.', 'PREAMBLE_DATA_CHANGED');
		});
		await storage.save();

		expect(storage.draft?.text).toBe('[1, 2]');
		expect(storage.draft?.error).toContain('[1,2]');
	});

	it('keeps the typed text when the current value cannot be loaded', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.put(dataEntry('greeting', text('From a chat')));
		server.read.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await storage.save();
		expect(storage.draft).toMatchObject({ text: 'Typed' });
		expect(storage.draft?.error).toContain('Failed to fetch');

		await storage.save();
		expect(storage.draft?.error).toContain('From a chat');
	});

	it('asks again before it deletes a value that changed', async () => {
		storage.askDelete(storage.entries[0]);
		server.put(dataEntry('greeting', text('From a chat')));
		await storage.confirm();
		expect(storage.confirmError).toContain('From a chat');
		expect(server.entries).toHaveLength(2);

		await storage.confirm();
		expect(storage.confirmation).toBeNull();
		expect(server.entries.map(({ key }) => key)).toEqual(['limit']);
	});

	it('closes the confirmation when a clear took effect but reported a conflict', async () => {
		storage.askClear();
		server.clear.mockImplementationOnce(async () => {
			server.entries = [];
			server.revision += 1;
			throw new client.ApiError(409, 'Read it again.', 'PREAMBLE_DATA_CHANGED');
		});
		await storage.confirm();

		expect(storage.data).toMatchObject({ state: 'ready', entries: [] });
		expect(storage.confirmation).toBeNull();
		expect(storage.confirmError).toBeNull();
	});

	it('asks again before it clears data that changed', async () => {
		storage.askClear();
		server.put(dataEntry('new', text('From a chat')));
		await storage.confirm();
		expect(storage.confirmError).toBeTruthy();
		expect(server.entries).toHaveLength(3);

		await storage.confirm();
		expect(storage.confirmation).toBeNull();
		expect(storage.entries).toEqual([]);
	});

	it('clears an unreadable file without a revision', async () => {
		server.unreadable = 'Unknown version 9';
		await storage.load();
		storage.askClear();
		await storage.confirm();
		expect(server.clear).toHaveBeenCalledWith({ id: ID, expectedRevision: null });
		expect(storage.data).toMatchObject({ state: 'ready', entries: [] });
	});
});
