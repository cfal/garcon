import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import * as m from '$lib/paraglide/messages.js';
import { answerConversationRequests, idleExecutionControl } from './conversation-workspace-fixture.js';
import ConversationWorkspaceEscapeHost from './ConversationWorkspaceEscapeHost.svelte';
import { getChatExecutionControl } from '$lib/api/chats.js';
import { refinePrompt } from '$lib/api/prompt-refinement.js';
import type { RefinePromptResponse } from '$shared/prompt-refinement';

vi.mock('$lib/api/prompt-refinement.js', () => ({
	refinePrompt: vi.fn(),
}));

vi.mock('$lib/chat/sync/reconnect-coordinator.svelte', () => ({
	ChatReconnectCoordinator: class {
		mount(): void {}
	},
}));

const mockRefinePrompt = vi.mocked(refinePrompt);

async function mountConversation(props: { usePanelActions?: boolean } = {}) {
	const { component } = render(ConversationWorkspaceEscapeHost, props);
	await waitFor(() => expect(component.currentCommands()).not.toBeNull());
	return component;
}

async function hideConversation(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Open test layer' }));
	await tick();
}

async function showConversation(): Promise<void> {
	window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
	await tick();
	await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Test dialog' })).toBeNull());
}

const reloadDialog = { name: m.sidebar_chats_reload_confirm_title() };
const navigatorDialog = { name: m.chat_user_message_navigator_title() };

async function cancelReloadDialog(): Promise<void> {
	const dialog = await screen.findByRole('dialog', reloadDialog);
	await fireEvent.click(within(dialog).getByRole('button', { name: m.sidebar_actions_cancel() }));
	await waitFor(() => expect(screen.queryByRole('dialog', reloadDialog)).toBeNull());
}

describe('ConversationWorkspace conversation commands', () => {
	beforeEach(answerConversationRequests);

	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
		localStorage.clear();
		vi.clearAllMocks();
	});

	it('withdraws every command when the conversation is gone', async () => {
		const component = await mountConversation();

		component.removeConversation();
		await tick();

		expect(component.currentCommands()).toBeNull();
	});

	it.each(['shown', 'hidden'] as const)(
		'asks for confirmation before a reload while %s and settles when the user cancels',
		async (visibility) => {
			const component = await mountConversation();
			if (visibility === 'hidden') await hideConversation();

			const settled = vi.fn();
			const reloading = component.currentCommands()!.reload('chat-1').finally(settled);
			await screen.findByRole('dialog', reloadDialog);
			await tick();
			expect(settled).not.toHaveBeenCalled();

			await cancelReloadDialog();
			await reloading;
		},
	);

	it('refuses to reload a chat that is not the open one', async () => {
		const component = await mountConversation();

		await expect(component.currentCommands()!.reload('chat-other')).rejects.toThrow(
			m.sidebar_chats_reload_requires_open_chat(),
		);
		expect(screen.queryByRole('dialog', reloadDialog)).toBeNull();
	});

	it('appends to the draft of the open chat while shown and while hidden', async () => {
		const component = await mountConversation();

		expect(component.currentCommands()!.appendToDraft('first block')).toBe('appended');
		await hideConversation();
		expect(component.currentCommands()!.appendToDraft('second block')).toBe('appended');

		expect(component.draftText('chat-1')).toBe('first block\n\nsecond block');
		await showConversation();
		expect(component.currentCommands()!.appendToDraft('first block')).toBe('duplicate');
	});

	it('opens the user message navigator while shown and while hidden', async () => {
		const component = await mountConversation();

		component.currentCommands()!.openUserMessageNavigator();
		await screen.findByRole('dialog', navigatorDialog);
		await fireEvent.keyDown(window, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog', navigatorDialog)).toBeNull());

		await hideConversation();
		component.currentCommands()!.openUserMessageNavigator();
		await screen.findByRole('dialog', navigatorDialog);
	});

	it('moves every command to the conversation that replaces it', async () => {
		const component = await mountConversation();
		const replaced = component.currentCommands()!;
		expect(replaced.appendToDraft('replaced block')).toBe('appended');
		await hideConversation();

		component.replaceConversation();
		await tick();

		const replacement = component.currentCommands()!;
		expect(replacement.panelActions).not.toBe(replaced.panelActions);
		expect(replacement.appendToDraft('replacement block')).toBe('appended');
		expect(component.draftText('chat-1')).toBe('replaced block\n\nreplacement block');
		const reloading = replacement.reload('chat-1');
		await cancelReloadDialog();
		await reloading;
		replacement.openUserMessageNavigator();
		await screen.findByRole('dialog', navigatorDialog);
	});

	it('aborts a queued refinement on an agent-only switch and ignores its late text', async () => {
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control: idleExecutionControl([
				{
					id: 'entry-1',
					content: 'Original queued text',
					kind: 'turn',
					attachments: [],
					revision: 1,
					createdAt: '2026-01-01T00:00:00.000Z',
					updatedAt: '2026-01-01T00:00:00.000Z',
				},
			]),
		});
		const pending = Promise.withResolvers<RefinePromptResponse>();
		mockRefinePrompt.mockReturnValueOnce(pending.promise);
		const component = await mountConversation({ usePanelActions: true });
		await fireEvent.click(await screen.findByRole('button', { name: m.chat_queue_edit_message() }));
		const textarea = await screen.findByRole<HTMLTextAreaElement>('textbox', {
			name: m.chat_queue_edit_message(),
		});
		await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
		const signal = mockRefinePrompt.mock.calls[0][1]?.signal;

		await fireEvent.click(screen.getByRole('button', { name: 'Use Codex' }));
		await waitFor(() => expect(signal?.aborted).toBe(true));
		pending.resolve({ success: true, refinedPrompt: 'Late refined text' });
		await pending.promise;
		await tick();
		await Promise.resolve();

		expect(component.selectedAgentId()).toBe('codex');
		expect(textarea.value).toBe('Original queued text');
		expect(textarea.readOnly).toBe(false);
	});
});
