import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { refreshStaleChatOwnership } from '../stale-chat-ownership.js';

const stale = () => new ApiError(409, 'Ownership changed', 'STALE_CHAT_OWNERSHIP');

describe('refreshStaleChatOwnership', () => {
	it('refreshes the chat list quietly after a stale ownership rejection', () => {
		const quietRefreshChats = vi.fn(async () => undefined);
		refreshStaleChatOwnership({ quietRefreshChats }, stale());
		expect(quietRefreshChats).toHaveBeenCalledOnce();
	});

	it.each([
		new ApiError(409, 'Busy', 'SESSION_BUSY', undefined, true),
		new ApiError(400, 'Unsupported', 'VALIDATION_FAILED'),
		new TypeError('Synthetic connection loss'),
	])('leaves the chat list alone for %s', (error) => {
		const quietRefreshChats = vi.fn(async () => undefined);
		refreshStaleChatOwnership({ quietRefreshChats }, error);
		expect(quietRefreshChats).not.toHaveBeenCalled();
	});

	it('keeps a failed refresh from surfacing', async () => {
		const quietRefreshChats = vi.fn(async () => {
			throw new Error('Synthetic refresh failure');
		});
		expect(() => refreshStaleChatOwnership({ quietRefreshChats }, stale())).not.toThrow();
		await vi.waitFor(() => expect(quietRefreshChats).toHaveBeenCalledOnce());
	});
});
