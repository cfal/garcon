import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { SubagentManagementEntry } from '$lib/chat/transcript/subagent-management';
import AgentsButton from '../AgentsButton.svelte';

let sessions: ChatSessionsStore;
vi.mock('$lib/context', () => ({
	getChatSessions: () => sessions,
	getOptionalTransientLayers: () => null,
}));
afterEach(cleanup);

function setup(isMobile = false, subagents: SubagentManagementEntry[] = []) {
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
	const onJumpToTool = vi.fn();
	const props = { parentChatId: 'parent', isMobile, onSelect, subagents, onJumpToTool };
	const view = render(AgentsButton, props);
	const trigger = screen.getByRole('button', { name: 'Agents' });
	return { trigger, onSelect, view, props, onJumpToTool };
}

it.each([false, true])(
	'filters direct delegates and tracks the selected id on reorder (mobile %s)',
	async (mobile) => {
		const { trigger, onSelect } = setup(mobile);
		expect(trigger.textContent?.trim()).toBe('1');
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox', { name: 'Search agents' });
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
		const focus = vi.spyOn(trigger, 'focus');
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelect).toHaveBeenCalledWith('a');
		await waitFor(() => expect(input.isConnected).toBe(false));
		expect(focus).not.toHaveBeenCalled();
	},
);

it('distinguishes no matches from no children and rejects stale selection', async () => {
	const { trigger, onSelect } = setup();
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	await fireEvent.input(input, { target: { value: 'nothing' } });
	screen.getByText('No matching agents');
	await fireEvent.input(input, { target: { value: 'alpha' } });
	sessions.patchChat('a', { parentChatId: 'd' });
	sessions.removeChat('b');
	await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
	expect(trigger.isConnected).toBe(false);
	await fireEvent.keyDown(input, { key: 'Enter' });
	expect(onSelect).not.toHaveBeenCalled();
});

it.each([true, false])(
	'returns focus on Escape and resets search on identity changes, mobile=%s',
	async (isMobile) => {
		const { trigger, view, props } = setup(isMobile);
		trigger.focus();
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox');
		await fireEvent.keyDown(input, { key: 'Escape' });
		await waitFor(() => expect(document.activeElement).toBe(trigger));
		await fireEvent.click(trigger);
		await fireEvent.input(await screen.findByRole('combobox'), { target: { value: 'alpha' } });
		await view.rerender({ ...props, parentChatId: 'a' });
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
		positions.push(Array.from(last.parentElement!.querySelectorAll('[role=option]')).indexOf(last));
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
	screen.getByText('No matching agents');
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
		const { trigger, view, props } = setup(mobile);
		const external = document.createElement('button');
		document.body.append(external);
		try {
			trigger.focus();
			await fireEvent.click(trigger);
			const input = await screen.findByRole('combobox');
			await waitFor(() => expect(document.activeElement).toBe(input));
			const focus = vi.spyOn(trigger, 'focus');
			const parentChatId = mobile === nextMobile ? 'a' : 'parent';
			const switching = view.rerender({ ...props, parentChatId, isMobile: nextMobile });
			external.focus();
			await switching;
			await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
			expect(focus).not.toHaveBeenCalled();
			expect(document.activeElement).toBe(external);
			await fireEvent.click(screen.getByRole('button', { name: 'Agents' }));
			const search = await screen.findByRole('combobox');
			expect(search.closest('[data-slot="dialog-content"]') !== null).toBe(nextMobile);
		} finally {
			external.remove();
		}
	},
);

function agent(
	id: string,
	overrides: Partial<SubagentManagementEntry> = {},
): SubagentManagementEntry {
	return {
		id,
		kind: 'subagent',
		name: 'Scout',
		status: 'running',
		statusLabel: 'Running',
		model: 'Model X',
		path: '/workspace/project',
		anchorId: `tool-${id}`,
		...overrides,
	};
}

it.each([false, true])(
	'counts both sources and searches names without changing the totals, mobile=%s',
	async (mobile) => {
		const { trigger, onJumpToTool, onSelect } = setup(mobile, [
			agent('root', { kind: 'root' }),
			agent('a'),
			agent('done', { name: 'Reviewer', status: 'completed', statusLabel: 'Completed' }),
			agent('paused', { name: 'Editor', status: 'interrupted', statusLabel: 'Interrupted' }),
		]);
		expect(trigger.title).toBe('2 active · 5 total');
		expect(document.getElementById(trigger.getAttribute('aria-describedby')!)?.textContent).toBe(
			trigger.title,
		);
		expect(trigger.textContent?.trim()).toBe('2');
		await fireEvent.click(trigger);
		const search = await screen.findByRole('combobox', { name: 'Search agents' });
		screen.getByRole('group', { name: 'Delegated chats' });
		screen.getByRole('group', { name: 'Subagents' });
		expect(screen.getAllByRole('option')).toHaveLength(5);
		await fireEvent.input(search, { target: { value: ' CoU ' } });
		expect(screen.queryByText('Delegated chats')).toBeNull();
		const row = screen.getByRole('option');
		expect(row.dataset.subagentId).toBe('a');
		screen.getByText('Running · Model X · /workspace/project');
		expect(trigger.title).toBe('2 active · 5 total');
		await fireEvent.input(search, { target: { value: 'Model X' } });
		screen.getByText('No matching agents');
		await fireEvent.input(search, { target: { value: 'BETA' } });
		expect(screen.queryByText('Subagents')).toBeNull();
		await fireEvent.input(search, { target: { value: 'reviewer' } });
		await fireEvent.click(screen.getByRole('option'));
		expect(onJumpToTool).toHaveBeenCalledWith('tool-done');
		expect(onSelect).not.toHaveBeenCalled();
	},
);

it('walks both sections, skips disabled jumps and retains a native selection with a matching chat id', async () => {
	const unavailable = agent('missing', { anchorId: undefined, name: 'Unavailable' });
	const { trigger, props, view, onSelect, onJumpToTool } = setup(false, [unavailable, agent('b')]);
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	const disabled = screen.getByRole('option', { name: /Unavailable/ });
	expect(disabled).toHaveProperty('disabled', true);
	const chatId = input.getAttribute('aria-activedescendant');
	await fireEvent.keyDown(input, { key: 'ArrowDown' });
	await fireEvent.keyDown(input, { key: 'ArrowDown' });
	const nativeId = input.getAttribute('aria-activedescendant');
	expect(nativeId).not.toBe(chatId);
	expect(screen.getByRole('option', { selected: true }).dataset.subagentId).toBe('b');
	await fireEvent.keyDown(input, { key: 'ArrowDown' });
	expect(input.getAttribute('aria-activedescendant')).toBe(chatId);
	await fireEvent.keyDown(input, { key: 'ArrowUp' });
	await view.rerender({
		...props,
		subagents: [agent('b', { status: 'closed', statusLabel: 'Closed' }), unavailable],
	});
	expect(input.getAttribute('aria-activedescendant')).toBe(nativeId);
	await fireEvent.keyDown(input, { key: 'Enter' });
	expect(onJumpToTool).toHaveBeenCalledWith('tool-b');
	expect(onSelect).not.toHaveBeenCalled();
});

it.each([false, true])(
	'shows idle native entries without a zero badge and dismisses on last removal, mobile=%s',
	async (mobile) => {
		const { trigger, view, props, onJumpToTool } = setup(mobile, [
			agent('idle', { anchorId: undefined, status: 'waiting', statusLabel: 'Waiting' }),
		]);
		sessions.removeChat('a');
		sessions.removeChat('b');
		await waitFor(() => expect(trigger.title).toBe('0 active · 1 total'));
		expect(trigger.textContent?.trim()).toBe('');
		expect(trigger.querySelector('svg')).not.toBeNull();
		expect(trigger.hasAttribute('data-agents-active')).toBe(false);
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox');
		expect(screen.queryByText('Delegated chats')).toBeNull();
		expect(input.hasAttribute('aria-activedescendant')).toBe(false);
		await fireEvent.keyDown(input, { key: 'ArrowUp' });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onJumpToTool).not.toHaveBeenCalled();
		const focus = vi.spyOn(trigger, 'focus');
		await view.rerender({ ...props, subagents: [agent('root', { kind: 'root' })] });
		await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
		expect(screen.queryByRole('button', { name: 'Agents' })).toBeNull();
		expect(focus).not.toHaveBeenCalled();
		await view.rerender({ ...props, subagents: [agent('new')] });
		expect(screen.getByRole('button', { name: 'Agents' }).title).toBe('1 active · 1 total');
		expect(screen.queryByRole('combobox')).toBeNull();
	},
);

it.each([false, true])(
	'synchronizes the active trigger itself and stops when only idle agents remain, mobile=%s',
	async (mobile) => {
		const { trigger, view, props } = setup(mobile);
		const animations = vi.spyOn(trigger, 'getAnimations');
		trigger.dispatchEvent(new Event('animationstart'));
		expect(animations).toHaveBeenCalledOnce();
		await fireEvent.click(trigger);
		const search = await screen.findByRole('combobox');
		await fireEvent.input(search, { target: { value: 'beta' } });
		sessions.patchChat('b', { isProcessing: false });
		await waitFor(() => expect(trigger.title).toBe('0 active · 2 total'));
		animations.mockClear();
		trigger.dispatchEvent(new Event('animationstart'));
		expect(animations).not.toHaveBeenCalled();
		await view.rerender({ ...props, subagents: [agent('native')] });
		expect(trigger.title).toBe('1 active · 3 total');
		expect(trigger.hasAttribute('data-agents-active')).toBe(true);
		expect(animations).toHaveBeenCalled();
		expect(screen.getByRole('combobox')).toBe(search);
		expect(search).toHaveProperty('value', 'beta');
	},
);

it('keeps a native row selected without scrolling it back on unrelated activity', async () => {
	const { trigger, view, props } = setup(false, [agent('native')]);
	await fireEvent.click(trigger);
	const input = await screen.findByRole('combobox');
	await fireEvent.keyDown(input, { key: 'ArrowUp' });
	const row = screen.getByRole('option', { selected: true });
	expect(row.dataset.subagentId).toBe('native');
	row.scrollIntoView = vi.fn();
	sessions.patchChat('a', { isProcessing: true });
	await waitFor(() => expect(trigger.title).toBe('3 active · 3 total'));
	expect(row.scrollIntoView).not.toHaveBeenCalled();
	await view.rerender({ ...props, subagents: [agent('native', { anchorId: undefined })] });
	expect(screen.getByRole('option', { selected: true }).dataset.delegatedChatId).toBe('b');
});

it('cancels the jump if a tool anchor is replaced during close', async () => {
	const { trigger, view, props, onJumpToTool } = setup(false, [agent('native')]);
	await fireEvent.click(trigger);
	const row = await screen.findByRole('option', { name: /Scout/ });
	row.click();
	await view.rerender({ ...props, subagents: [agent('native', { anchorId: 'replacement' })] });
	expect(onJumpToTool).not.toHaveBeenCalled();
});

it('uses the originating panel jump callback when the view changes during close', async () => {
	const { trigger, view, props, onJumpToTool } = setup(false, [agent('native')]);
	const replacement = vi.fn();
	await fireEvent.click(trigger);
	const row = await screen.findByRole('option', { name: /Scout/ });
	const focus = vi.spyOn(trigger, 'focus');
	row.click();
	await view.rerender({ ...props, onJumpToTool: replacement });
	expect(onJumpToTool).toHaveBeenCalledWith('tool-native');
	expect(replacement).not.toHaveBeenCalled();
	expect(focus).not.toHaveBeenCalled();
});

it.each([false, true])(
	'returns focus to Agents after Enter jumps to a native tool, mobile=%s',
	async (mobile) => {
		const { trigger, onJumpToTool } = setup(mobile, [agent('native')]);
		await fireEvent.click(trigger);
		const input = await screen.findByRole('combobox');
		await fireEvent.keyDown(input, { key: 'ArrowUp' });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onJumpToTool).toHaveBeenCalledWith('tool-native');
		await waitFor(() => expect(input.isConnected).toBe(false));
		expect(document.activeElement).toBe(trigger);
	},
);

it.each([false, true])(
	'leaves focus with an external destination after a native jump, mobile=%s',
	async (mobile) => {
		const { trigger, onJumpToTool } = setup(mobile, [agent('native')]);
		const external = document.createElement('button');
		document.body.append(external);
		try {
			onJumpToTool.mockImplementation(() => external.focus());
			await fireEvent.click(trigger);
			const input = await screen.findByRole('combobox');
			await fireEvent.keyDown(input, { key: 'ArrowUp' });
			const focus = vi.spyOn(trigger, 'focus');
			await fireEvent.keyDown(input, { key: 'Enter' });
			expect(document.activeElement).toBe(external);
			expect(focus).not.toHaveBeenCalled();
		} finally {
			external.remove();
		}
	},
);

it('does not restore native focus when the panel switches chats during close', async () => {
	const { trigger, view, props, onJumpToTool } = setup(false, [agent('native')]);
	await fireEvent.click(trigger);
	const row = await screen.findByRole('option', { name: /Scout/ });
	const focus = vi.spyOn(trigger, 'focus');
	row.click();
	await view.rerender({ ...props, parentChatId: 'a' });
	expect(onJumpToTool).not.toHaveBeenCalled();
	expect(focus).not.toHaveBeenCalled();
});
