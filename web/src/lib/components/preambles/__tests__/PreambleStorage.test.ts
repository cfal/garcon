import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import * as navigation from '$lib/chat/actions/chat-navigation.js';
import { chatEntry } from '$lib/app/__tests__/fixtures.js';
import { globalPreamble } from './preamble-fixtures.js';
import type { WsConnection } from '$lib/ws/connection.svelte.js';
import PreamblesSectionTestHost from './PreamblesSectionTestHost.svelte';
import { PreambleDataFake, dataEntry } from './preamble-data-fake.js';

const nativeClientWidth = Object.getOwnPropertyDescriptor(
	HTMLElement.prototype,
	'clientWidth',
)!.get!;
Object.defineProperty(HTMLElement.prototype, 'clientWidth', {
	configurable: true,
	get(this: HTMLElement) {
		if (!this.hasAttribute('data-sort-key')) return nativeClientWidth.call(this);
		return 120;
	},
});

vi.mock('$lib/chat/actions/chat-navigation.js', () => ({ gotoChat: vi.fn() }));

const chat = chatEntry('chat-1', { title: 'Synthetic chat' });

function show(readOnlyReason?: string): WsConnection {
	let ws!: WsConnection;
	render(PreamblesSectionTestHost, {
		snapshot: {
			revision: 1,
			readOnlyReason,
			preambles: [
				globalPreamble('text', 'Notes', 'Use text.'),
				{ ...globalPreamble('script', 'Team', ''), script: 'pass' },
			],
		},
		chats: [chat],
		onContexts: (created) => (ws = created.ws),
	});
	return ws;
}

const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });

async function openStorage(): Promise<HTMLElement> {
	await fireEvent.keyDown(button('More actions for Team'), { key: 'Enter' });
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Script data' }));
	return screen.findByRole('dialog', { name: 'Edit text or script snippet' });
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
	});

	it('opens from the row of a script and lists its entries', async () => {
		show();
		const dialog = await openStorage();

		expect(await within(dialog).findByText('Hello world')).toBeTruthy();
		expect(within(dialog).getByText('9007199254740993')).toBeTruthy();
		expect(within(dialog).getByText('27 B of 64 KB used')).toBeTruthy();
		expect(within(dialog).getAllByRole('button', { name: /^Changed by/ })).toHaveLength(1);
	});

	it('allows inspecting script data without changing a read-only library', async () => {
		show('Disk full');
		await openStorage();
		await screen.findByText('Hello world');
		for (const name of ['Add key', 'Edit greeting', 'Delete greeting', 'Clear everything']) {
			expect(button(name).disabled).toBe(true);
		}
	});

	it('asks before the chat link discards edits of the preamble', async () => {
		show();
		await fireEvent.click(button('Edit Team'));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Renamed' },
		});
		await fireEvent.click(screen.getByRole('tab', { name: /Data/ }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Changed by Synthetic chat' }));
		expect(navigation.gotoChat).not.toHaveBeenCalled();

		await fireEvent.click(button('Discard'));
		expect(navigation.gotoChat).toHaveBeenCalledWith('chat-1');
	});

	it('has no stored data in the edit dialog of a text preamble', async () => {
		show();
		await fireEvent.click(button('Edit Notes'));
		expect(screen.queryByRole('tab', { name: /Data/ })).toBeNull();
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

	it('returns to stored data on Escape without closing the preamble', async () => {
		show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		await fireEvent.keyDown(screen.getByRole('textbox', { name: 'Value' }), { key: 'Escape' });
		expect(await screen.findByRole('button', { name: 'Edit greeting' })).toBeTruthy();
		expect(screen.getByRole('dialog', { name: 'Edit text or script snippet' })).toBeTruthy();
	});

	it('keeps a draft until discard is confirmed', async () => {
		show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		const input = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Value' });
		await fireEvent.input(input, { target: { value: 'Mine' } });
		await fireEvent.keyDown(input, { key: 'Escape' });
		const dialog = await screen.findByRole('dialog', { name: 'Discard unsaved changes?' });
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		expect(input.value).toBe('Mine');
		await fireEvent.click(button('Cancel'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Discard' }));
		expect(await screen.findByRole('button', { name: 'Edit greeting' })).toBeTruthy();
	});

	it('offers only to clear an unreadable file', async () => {
		server.unreadable = 'Unknown version 9';
		show();
		const dialog = await openStorage();
		expect((await within(dialog).findByRole('alert')).textContent).toContain('Unknown version 9');
		expect(within(dialog).getByRole('button', { name: 'Clear everything' })).toBeTruthy();
		expect(within(dialog).queryByRole('button', { name: 'Add key' })).toBeNull();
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
		const ws = show();
		await openStorage();
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit greeting' }));
		const value = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Value' });
		await fireEvent.input(value, { target: { value: 'Mine' } });
		ws.isConnected = false;
		expect(await screen.findByText(/^Disconnected from the controller/)).toBeTruthy();
		await fireEvent.keyDown(value, { key: 'Enter', ctrlKey: true });
		expect(server.set).not.toHaveBeenCalled();
		expect(button('Save value').disabled).toBe(true);
		expect(value.value).toBe('Mine');

		ws.isConnected = true;
		await waitFor(() => expect(button('Save value').disabled).toBe(false));
	});
});
