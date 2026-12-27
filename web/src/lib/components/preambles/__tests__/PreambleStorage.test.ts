import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import * as navigation from '$lib/chat/actions/chat-navigation.js';
import type { ChatListEntry } from '$shared/chat-list';
import type { Preamble } from '$shared/preambles';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import type { WsConnection } from '$lib/ws/connection.svelte.js';
import PreamblesSectionTestHost from './PreamblesSectionTestHost.svelte';
import { PreambleDataFake, dataEntry } from './preamble-data-fake.js';

const api = vi.hoisted(() => ({ current: null as unknown as PreambleDataFake }));
vi.mock('$lib/api/preamble-data.js', () => ({
	readPreambleData: (id: string) => api.current.read(id),
	setPreambleData: (request: Parameters<PreambleDataFake['set']>[0]) => api.current.set(request),
	deletePreambleData: (request: Parameters<PreambleDataFake['remove']>[0]) =>
		api.current.remove(request),
	clearPreambleData: (request: Parameters<PreambleDataFake['clear']>[0]) =>
		api.current.clear(request),
}));
vi.mock('$lib/chat/actions/chat-navigation.js', () => ({ gotoChat: vi.fn() }));

function preamble(id: string, title: string, script?: string): Preamble {
	return {
		id,
		enabled: true,
		title,
		content: script ? '' : 'Use text.',
		...(script ? { script } : {}),
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
}

const chat: ChatListEntry = {
	id: 'chat-1',
	agentId: 'claude',
	model: 'synthetic',
	title: 'Synthetic chat',
	projectPath: '/workspace/project',
	orderGroup: 'normal',
	tags: [],
	permissionMode: 'default',
	thinkingMode: 'none',
	activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
	preview: { lastMessage: '' },
	isPinned: false,
	isArchived: false,
	isActive: false,
	isProcessing: false,
	processingPhase: null,
	isUnread: false,
	activityStatus: null,
	canReloadFromNativeHistory: false,
	agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
	parentChatId: null,
	lineage: null,
	agentOwnershipEpoch: 'epoch-1',
};

function show(): { ws: WsConnection; appShell: AppShellStore } {
	let contexts!: { ws: WsConnection; appShell: AppShellStore };
	render(PreamblesSectionTestHost, {
		snapshot: {
			revision: 1,
			preambles: [preamble('text', 'Notes'), preamble('script', 'Team', 'pass')],
		},
		chats: [chat],
		onContexts: (created) => (contexts = created),
	});
	return contexts;
}

const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });

async function openStorage(): Promise<HTMLElement> {
	await fireEvent.click(button('Stored data of Team'));
	return screen.findByRole('dialog', { name: 'Stored data of Team' });
}

describe('stored data of a preamble', () => {
	let server: PreambleDataFake;

	beforeEach(() => {
		vi.mocked(navigation.gotoChat).mockClear();
		HTMLElement.prototype.scrollIntoView = vi.fn();
		server = new PreambleDataFake();
		server.entries = [
			dataEntry('greeting', { type: 'text', text: 'Hello\nworld' }, 'chat-1'),
			dataEntry('limit', { type: 'json', text: '9007199254740993' }, 'deleted-chat'),
		];
		api.current = server;
	});

	it('opens from the row of a script and lists its entries', async () => {
		show();
		expect(screen.queryByRole('button', { name: 'Stored data of Notes' })).toBeNull();
		const dialog = await openStorage();

		expect(await within(dialog).findByText('Hello world')).toBeTruthy();
		expect(within(dialog).getByText('9007199254740993')).toBeTruthy();
		expect(within(dialog).getByText('27 B of 64 KB used')).toBeTruthy();
		expect(within(dialog).getAllByRole('button', { name: /^Changed by/ })).toHaveLength(1);
	});

	it('opens the chat that made an entry', async () => {
		const { appShell } = show();
		appShell.openPreambles();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Changed by Synthetic chat' }));

		expect(navigation.gotoChat).toHaveBeenCalledWith('chat-1');
		expect(appShell.showPreambles).toBe(false);
	});

	it('asks before the chat link discards edits of the preamble', async () => {
		show();
		await fireEvent.click(button('Edit Team'));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Renamed' },
		});
		await fireEvent.click(button('Stored data'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Changed by Synthetic chat' }));
		expect(navigation.gotoChat).not.toHaveBeenCalled();

		await fireEvent.click(button('Discard and open chat'));
		expect(navigation.gotoChat).toHaveBeenCalledWith('chat-1');
	});

	it('has no stored data in the edit dialog of a text preamble', async () => {
		show();
		await fireEvent.click(button('Edit Notes'));
		expect(screen.queryByRole('button', { name: 'Stored data' })).toBeNull();
	});

	it('edits a value and returns the focus to its row', async () => {
		show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		const value = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Value' });
		expect(value.value).toBe('Hello\nworld');
		expect(document.activeElement).toBe(value);
		await fireEvent.input(value, { target: { value: 'Goodbye' } });
		await fireEvent.keyDown(value, { key: 'Enter', ctrlKey: true });

		expect(await screen.findByText('Goodbye')).toBeTruthy();
		await waitFor(() => expect(document.activeElement).toBe(button('Edit greeting')));
	});

	for (const action of ['Cancel', 'Escape']) {
		it(`keeps a draft until discard is confirmed via ${action}`, async () => {
			show();
			await openStorage();
			await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
			const input = screen.getByRole('textbox', { name: 'Value' });
			await fireEvent.input(input, { target: { value: 'Mine' } });
			if (action === 'Cancel') await fireEvent.click(button('Cancel'));
			else await fireEvent.keyDown(input, { key: 'Escape' });
			const dialog = await screen.findByRole('dialog', { name: 'Discard unsaved changes?' });
			await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
			expect((input as HTMLTextAreaElement).value).toBe('Mine');
			await fireEvent.click(button('Cancel'));
			await fireEvent.click(await screen.findByRole('button', { name: 'Discard' }));
			expect(await screen.findByRole('button', { name: 'Edit greeting' })).toBeTruthy();
		});
	}

	it('shows both values after a conflict', async () => {
		show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Value' }), {
			target: { value: 'Mine' },
		});
		server.put(dataEntry('greeting', { type: 'json', text: '42' }));
		await fireEvent.click(button('Save'));

		const current = await screen.findByRole<HTMLTextAreaElement>('textbox', {
			name: 'Value stored now (JSON)',
		});
		expect(current.value).toBe('42');
		expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Your value' }).value).toBe(
			'Mine',
		);
		await fireEvent.click(button('Save my value'));
		expect(await screen.findByText('Mine')).toBeTruthy();
	});

	it('deletes a key and clears everything only after a confirmation', async () => {
		show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Delete greeting' }));
		expect(server.remove).not.toHaveBeenCalled();
		await fireEvent.click(button('Delete key'));
		await waitFor(() => expect(screen.queryByText('greeting')).toBeNull());

		await fireEvent.click(button('Clear everything'));
		expect(server.clear).not.toHaveBeenCalled();
		const confirmation = await screen.findByRole('dialog', { name: 'Clear Stored Data' });
		await fireEvent.click(within(confirmation).getByRole('button', { name: 'Clear everything' }));
		expect(await screen.findByText('This preamble has no stored data.')).toBeTruthy();
	});

	it('offers only to clear an unreadable file', async () => {
		server.unreadable = 'Unknown version 9';
		show();
		const dialog = await openStorage();
		expect((await within(dialog).findByRole('alert')).textContent).toContain('Unknown version 9');
		expect(
			within(dialog)
				.getAllByRole('button')
				.map((entry) => entry.textContent?.trim()),
		).toEqual(['Clear everything', 'Close']);
	});

	it('shows a failed load and tries again', async () => {
		server.read.mockRejectedValueOnce(new Error('Synthetic failure'));
		show();
		await openStorage();
		expect(await screen.findByText('Synthetic failure')).toBeTruthy();
		await fireEvent.click(button('Retry'));
		expect(await screen.findByText('greeting')).toBeTruthy();
	});

	it('keeps typed text but does not save while disconnected', async () => {
		const { ws } = show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		const value = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Value' });
		await fireEvent.input(value, { target: { value: 'Mine' } });
		ws.isConnected = false;
		expect(await screen.findByText(/^Disconnected from the controller/)).toBeTruthy();
		await fireEvent.keyDown(value, { key: 'Enter', ctrlKey: true });
		expect(server.set).not.toHaveBeenCalled();
		expect(button('Save').disabled).toBe(true);
		expect(value.value).toBe('Mine');

		ws.isConnected = true;
		await waitFor(() => expect(button('Save').disabled).toBe(false));
	});
});
