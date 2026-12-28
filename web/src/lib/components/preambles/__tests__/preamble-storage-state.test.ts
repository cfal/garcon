import { beforeEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import * as m from '$lib/paraglide/messages.js';
import type { PreambleDataValue } from '$shared/preamble-data';
import { PreambleStorageState } from '../preamble-storage-state.svelte.js';
import { PreambleDataFake, dataEntry } from './preamble-data-fake.js';

const ID = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const text = (value: string): PreambleDataValue => ({ type: 'text', text: value });
const json = (value: string): PreambleDataValue => ({ type: 'json', text: value });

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
			new ApiError(400, 'Line 1: expected a value', 'PREAMBLE_VALIDATION_FAILED'),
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

		expect(storage.draft).toMatchObject({
			text: 'Typed',
			conflict: { current: text('From a chat') },
		});
		expect(storage.canSave).toBe(false);

		server.put(dataEntry('greeting', text('From a second chat')));
		await storage.replaceCurrent();
		expect(storage.draft?.conflict).toEqual({ current: text('From a second chat') });

		await storage.replaceCurrent();
		expect(storage.draft).toBeNull();
		expect(server.entries.find(({ key }) => key === 'greeting')?.value).toEqual(text('Typed'));
	});

	it('stores the value again when the key was deleted meanwhile', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.entries = [];
		await storage.save();
		expect(storage.draft?.conflict).toEqual({ current: null });

		await storage.replaceCurrent();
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
			throw new ApiError(409, 'Read it again.', 'PREAMBLE_DATA_CHANGED');
		});
		await storage.save();

		expect(storage.draft).toMatchObject({
			text: '[1, 2]',
			conflict: { current: json('[1,2]') },
			error: null,
		});
		expect(m.preamble_storage_conflict_changed()).toBe(
			'This key no longer has the value you opened. Choose which value to keep.',
		);
	});

	it('keeps the typed text when the current value cannot be loaded', async () => {
		storage.edit(storage.entries[0]);
		storage.draft!.text = 'Typed';
		server.put(dataEntry('greeting', text('From a chat')));
		server.read.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		await storage.save();
		expect(storage.draft).toMatchObject({ text: 'Typed', conflict: null });
		expect(storage.draft?.error).toContain('Failed to fetch');

		await storage.save();
		expect(storage.draft?.conflict).toEqual({ current: text('From a chat') });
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
			throw new ApiError(409, 'Read it again.', 'PREAMBLE_DATA_CHANGED');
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
