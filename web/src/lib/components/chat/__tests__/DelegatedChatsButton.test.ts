import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import DelegatedChatsButton from '../DelegatedChatsButton.svelte';

let sessions: ChatSessionsStore;
vi.mock('$lib/context', () => ({
	getChatSessions: () => sessions,
	getOptionalTransientLayers: () => null,
}));
afterEach(cleanup);

function setup(isMobile = false) {
	sessions = new ChatSessionsStore();
	sessions.byId = {
		parent: chat('parent'),
		a: chat('a', { parentChatId: 'parent', title: 'Alpha test', isArchived: true }),
		b: chat('b', {
			parentChatId: 'parent',
			title: 'Beta test',
			lastActivityAt: '2026-02-01',
			isProcessing: true,
		}),
		c: chat('c', { parentChatId: 'a' }),
		d: chat('d'),
	};
	sessions.order = Object.keys(sessions.byId);
	const onSelect = vi.fn();
	const view = render(DelegatedChatsButton, { parentChatId: 'parent', isMobile, onSelect });
	const trigger = screen.getByRole('button', { name: 'Delegated chats' });
	return { trigger, onSelect, view };
}

it.each([false, true])(
	'filters direct delegates and tracks the selected id on reorder (mobile %s)',
	async (mobile) => {
		const { trigger, onSelect } = setup(mobile);
		expect(trigger.textContent).toContain('2');
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox', { name: 'Search by title' });
		await waitFor(() => expect(document.activeElement).toBe(input));
		expect(screen.getAllByRole('option').map((row) => row.dataset.delegatedChatId)).toEqual([
			'b',
			'a',
		]);
		screen.getByText('Archived');
		await fireEvent.input(input, { target: { value: ' TEST ' } });
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		sessions.patchChat('a', { lastActivityAt: '2026-03-01' });
		await waitFor(() => expect(screen.getAllByRole('option')[0].dataset.delegatedChatId).toBe('a'));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelect).toHaveBeenCalledWith('a');
	},
);

it('distinguishes no matches from no children and rejects stale selection', async () => {
	const { trigger, onSelect } = setup();
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	await fireEvent.input(input, { target: { value: 'nothing' } });
	screen.getByText('No matching chats');
	await fireEvent.input(input, { target: { value: 'alpha' } });
	sessions.patchChat('a', { parentChatId: 'd' });
	sessions.removeChat('b');
	await screen.findByText('No delegated chats');
	expect(trigger.textContent).toContain('0');
	await fireEvent.keyDown(input, { key: 'Enter' });
	expect(onSelect).not.toHaveBeenCalled();
});

it.each([true, false])(
	'returns focus on Escape and resets search on identity changes, mobile=%s',
	async (isMobile) => {
		const { trigger, view, onSelect } = setup(isMobile);
		trigger.focus();
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox');
		await fireEvent.keyDown(input, { key: 'Escape' });
		await waitFor(() => expect(document.activeElement).toBe(trigger));
		await fireEvent.click(trigger);
		await fireEvent.input(await screen.findByRole('combobox'), { target: { value: 'alpha' } });
		await view.rerender({ parentChatId: 'a', isMobile, onSelect });
		await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
		await fireEvent.click(trigger);
		expect(await screen.findByRole('combobox')).toHaveProperty('value', '');
		expect(screen.getByRole('option').dataset.delegatedChatId).toBe('c');
	},
);

it('recovers after removal and searches the displayed title', async () => {
	const { trigger } = setup();
	sessions.patchChat('a', { title: '' });
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	sessions.removeChat('b');
	await waitFor(() =>
		expect(screen.getByRole('option', { selected: true }).dataset.delegatedChatId).toBe('a'),
	);
	await fireEvent.input(input, { target: { value: ' NEW CHAT ' } });
	expect(screen.getByRole('option').dataset.delegatedChatId).toBe('a');
});

it('lets navigation move focus out of the mobile dialog', async () => {
	const { trigger, onSelect } = setup(true);
	const composer = document.createElement('textarea');
	document.body.append(composer);
	try {
		onSelect.mockImplementation(() => composer.focus());
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox');
		await waitFor(() => expect(document.activeElement).toBe(input));
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(document.activeElement).toBe(composer);
	} finally {
		composer.remove();
	}
});

it('keeps every match in activity order with creation and id ties', async () => {
	const { trigger } = setup();
	const many = Array.from({ length: 30 }, (_, i) =>
		chat(String(i).padStart(2, '0'), {
			parentChatId: 'parent',
			title: i === 0 ? 'Match' : 'A match',
			lastActivityAt: '2026-05-01',
			createdAt: i === 1 ? '2026-03-01' : '2026-02-01',
		}),
	);
	sessions.byId = {
		...sessions.byId,
		...Object.fromEntries(many.map((record) => [record.id, record])),
	};
	sessions.order = Object.keys(sessions.byId);
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	await fireEvent.input(input, { target: { value: 'match' } });
	const rows = screen.getAllByRole('option').map((row) => row.dataset.delegatedChatId);
	expect(rows).toHaveLength(30);
	expect(rows.slice(0, 2)).toEqual(['01', '29']);
	expect(rows.at(-1)).toBe('00');
});

it('keeps the replacement selected when a different child becomes most recent', async () => {
	const { trigger, onSelect } = setup();
	sessions.patchChat('d', { parentChatId: 'parent', lastActivityAt: '2026-01-15' });
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	sessions.removeChat('b');
	await waitFor(() =>
		expect(screen.getByRole('option', { selected: true }).dataset.delegatedChatId).toBe('d'),
	);
	sessions.patchChat('a', { lastActivityAt: '2026-03-01' });
	await waitFor(() => expect(screen.getAllByRole('option')[0].dataset.delegatedChatId).toBe('a'));
	await fireEvent.keyDown(input, { key: 'Enter' });
	expect(onSelect).toHaveBeenCalledWith('d');
});

it('reveals the active child after its row moves from last to first', async () => {
	const { trigger } = setup();
	const extra = Array.from({ length: 38 }, (_, i) =>
		chat(String(i), { parentChatId: 'parent', lastActivityAt: '2026-01-15' }),
	);
	sessions.byId = {
		...sessions.byId,
		...Object.fromEntries(extra.map((record) => [record.id, record])),
	};
	sessions.order = Object.keys(sessions.byId);
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	const rows = screen.getAllByRole('option');
	expect(rows).toHaveLength(40);
	const last = rows[39];
	const positions: number[] = [];
	last.scrollIntoView = () => {
		positions.push(Array.from(last.parentElement!.children).indexOf(last));
	};
	await fireEvent.keyDown(input, { key: 'ArrowUp' });
	expect(positions).toEqual([39]);
	sessions.patchChat(last.dataset.delegatedChatId!, { lastActivityAt: '2026-03-01' });
	await waitFor(() => expect(screen.getAllByRole('option')[0]).toBe(last));
	expect(positions).toEqual([39, 0]);
});

it('keeps the first live match selected when more results arrive', async () => {
	const { trigger, onSelect } = setup();
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	await fireEvent.input(input, { target: { value: 'live' } });
	screen.getByText('No matching chats');
	sessions.patchChat('a', { title: 'Live match' });
	await screen.findByRole('option', { selected: true });
	sessions.patchChat('b', { title: 'Newer live match' });
	await waitFor(() => expect(screen.getAllByRole('option')[0].dataset.delegatedChatId).toBe('b'));
	await fireEvent.keyDown(input, { key: 'Enter' });
	expect(onSelect).toHaveBeenCalledWith('a');
});

it.each([
	{ mobile: false, nextMobile: false },
	{ mobile: true, nextMobile: true },
	{ mobile: true, nextMobile: false },
	{ mobile: false, nextMobile: true },
])(
	'keeps external focus when replacing an open picker from $mobile to $nextMobile',
	async ({ mobile, nextMobile }) => {
		const { trigger, view, onSelect } = setup(mobile);
		const external = document.createElement('button');
		document.body.append(external);
		try {
			trigger.focus();
			await fireEvent.click(trigger);
			const input = await screen.findByRole('combobox');
			await waitFor(() => expect(document.activeElement).toBe(input));
			const focus = vi.spyOn(trigger, 'focus');
			const parentChatId = mobile === nextMobile ? 'a' : 'parent';
			const switching = view.rerender({ parentChatId, isMobile: nextMobile, onSelect });
			external.focus();
			await switching;
			await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
			expect(focus).not.toHaveBeenCalled();
			expect(document.activeElement).toBe(external);
			await fireEvent.click(screen.getByRole('button', { name: 'Delegated chats' }));
			const search = await screen.findByRole('combobox');
			expect(search.closest('[data-slot="dialog-content"]') !== null).toBe(nextMobile);
		} finally {
			external.remove();
		}
	},
);
