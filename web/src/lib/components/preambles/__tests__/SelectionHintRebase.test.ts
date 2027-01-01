import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import * as api from '$lib/api/chat-preambles.js';
import Host from './ChatPreambleSelectionTestHost.svelte';
import { globalPreamble } from './preamble-fixtures.js';

afterEach(() => vi.restoreAllMocks());

it('explains what Save will change after refreshing a conflicting selection', async () => {
	const chatId = '1783725900000200';
	const transcriptViewId = '12345678-1234-4123-8123-123456789abc';
	const a = globalPreamble('3502b645-222b-49d2-ac39-1c91f9fb1174', 'Alpha', 'First');
	const b = globalPreamble('80becfa6-c9c7-4b31-9190-fd23c0bedf9c', 'Beta', 'Second');
	const response = (revision: number, entries: typeof a[]) => ({
		success: true as const,
		chatId,
		transcriptViewId,
		canonicalProjectPath: '/repo',
		selection: { revision, orderedPreambleIds: entries.map((p) => p.id) },
		projection: { catalogRevision: 1, eligiblePreambles: entries, unavailable: [] },
	});
	vi.spyOn(api, 'getChatPreambleSelection')
		.mockResolvedValueOnce(response(0, []))
		.mockResolvedValueOnce(response(1, [a, b]));
	vi.spyOn(api, 'updateChatPreambleSelection').mockRejectedValueOnce(
		new ApiError(409, 'changed', 'PREAMBLE_SELECTION_REVISION_CONFLICT'),
	);
	render(Host, {
		mode: 'saved-chat',
		snapshot: { revision: 1, preambles: [a, b] },
		draftIds: [],
		onAppShell: (shell) => shell.openChatPreambleSelection(chatId, transcriptViewId),
	});
	await fireEvent.click(await screen.findByRole('switch', { name: 'Add Alpha' }));
	const hint = () => document.querySelector('[data-slot="chat-preamble-selection-hint"]')?.textContent?.trim();
	expect(hint()).toBe('The agent gets it with your next message.');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Refresh' }));
	await screen.findByRole('switch', { name: 'Remove Alpha' });
	await screen.findByRole('switch', { name: 'Add Beta' });
	expect(api.getChatPreambleSelection).toHaveBeenCalledTimes(2);
	expect(hint()).toBe('What the agent has read stays in the conversation.');
});
