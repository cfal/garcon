import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	chatDraftStorageKey,
	getLocalStorageItem,
	getSessionStorageItem,
	LOCAL_STORAGE_KEYS,
	removeLocalStorageItem,
	SESSION_STORAGE_KEYS,
	setLocalStorageItem,
	setSessionStorageItem,
} from '../local-persistence';

describe('local persistence helpers', () => {
	afterEach(() => {
		vi.restoreAllMocks();
		localStorage.clear();
		sessionStorage.clear();
	});

	it('reads, writes, and removes localStorage keys', () => {
		setLocalStorageItem(LOCAL_STORAGE_KEYS.authToken, 'token');

		expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.authToken)).toBe('token');

		removeLocalStorageItem(LOCAL_STORAGE_KEYS.authToken);

		expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.authToken)).toBeNull();
	});

	it('builds typed chat draft keys', () => {
		const key = chatDraftStorageKey('chat-1');

		setLocalStorageItem(key, 'draft');

		expect(localStorage.getItem('chat_draft_chat-1')).toBe('draft');
	});

	it('reads and writes sessionStorage keys', () => {
		setSessionStorageItem(SESSION_STORAGE_KEYS.terminalClientId, 'client-1');

		expect(getSessionStorageItem(SESSION_STORAGE_KEYS.terminalClientId)).toBe('client-1');
	});

	it('treats storage failures as empty state', () => {
		vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
			throw new Error('storage unavailable');
		});
		vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
			throw new Error('storage unavailable');
		});
		vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(() => {
			throw new Error('storage unavailable');
		});

		expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.authToken)).toBeNull();
		expect(getSessionStorageItem(SESSION_STORAGE_KEYS.terminalClientId)).toBeNull();
		expect(() => setLocalStorageItem(LOCAL_STORAGE_KEYS.authToken, 'token')).not.toThrow();
		expect(() => setSessionStorageItem(SESSION_STORAGE_KEYS.terminalClientId, 'client-1')).not.toThrow();
	});
});
