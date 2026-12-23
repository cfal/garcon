import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	AssistantMessage,
	AssistantProgressMessage,
	ThinkingMessage,
	parseChatMessage,
} from '$shared/chat-types';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import ConversationMessageHost from './ConversationMessageHost.svelte';

const copyToClipboard = vi.hoisted(() => vi.fn().mockResolvedValue(true));
vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));

const TS = '2026-01-01T00:00:00.000Z';
const SUMMARIZED_NOTE = 'Summarized by the provider, wording may differ';

describe('ConversationMessage assistant-progress', () => {
	afterEach(() => {
		cleanup();
		copyToClipboard.mockClear();
	});

	it('is visible with Show thinking off and renders Markdown through the assistant path with the plain visible hint', () => {
		const localSettings = createLocalSettingsStore();
		localSettings.showThinking = false;
		const content =
			'Checking **setup** with `bun`\n\n- step one\n- step two\n\n[Docs](https://example.com/docs)';
		const progress = new AssistantProgressMessage(TS, content);
		const assistantView = render(ConversationMessageHost, {
			message: new AssistantMessage(TS, content),
		});
		const assistantMarkdownClass =
			assistantView.container.querySelector('.markdown-body')?.className;
		expect(assistantMarkdownClass).toBeTruthy();
		const assistantProseClass = assistantView.container.querySelector('.typography-chat-prose')?.className;
		expect(assistantProseClass).toBeTruthy();
		assistantView.unmount();

		const { container } = render(ConversationMessageHost, {
			message: progress,
			showThinking: false,
			localSettings,
		});

		const row = container.querySelector<HTMLElement>(
			'[data-chat-message-type="assistant-progress"]',
		);
		expect(row).not.toBeNull();
		expect(row?.classList.contains('chat-message')).toBe(true);
		expect(row?.classList.contains('assistant-progress')).toBe(true);
		expect(row?.classList.contains('assistant')).toBe(false);
		expect(row?.classList.contains('thinking')).toBe(false);

		expect(row?.querySelector('.markdown-body')?.className).toBe(assistantMarkdownClass);
		expect(assistantProseClass).toBeTruthy();
		expect(row?.querySelector('.typography-chat-prose')?.className).toBe(assistantProseClass);
		expect(row?.querySelector('strong')?.textContent).toBe('setup');
		expect(row?.querySelector('code')?.textContent).toBe('bun');
		expect(Array.from(row?.querySelectorAll('li') ?? []).map((li) => li.textContent)).toEqual([
			'step one',
			'step two',
		]);
		const link = row?.querySelector('a');
		expect(link?.textContent).toBe('Docs');
		expect(link?.getAttribute('href')).toBe('https://example.com/docs');

		expect(screen.getByText(SUMMARIZED_NOTE)).toBeTruthy();
		const hint = row?.querySelector<HTMLElement>('[data-slot="assistant-progress-hint"]');
		expect(hint).toBeDefined();
		expect(hint?.tagName).toBe('P');
		expect(hint?.textContent?.trim()).toBe(SUMMARIZED_NOTE);
		expect(hint?.querySelector('svg')).toBeNull();
		expect(hint?.querySelector('button')).toBeNull();
		expect(hint?.hasAttribute('title')).toBe(false);
		expect(hint?.querySelector('[title]')).toBeNull();
		expect(hint?.querySelector('.sr-only')).toBeNull();
		expect(hint?.querySelector('[role="tooltip"]')).toBeNull();
		expect(row?.querySelectorAll('[title]')).toHaveLength(0);
		expect(row?.textContent?.match(/Summarized/g)).toHaveLength(1);

		expect(hint?.className).not.toMatch(/\bborder\b|\bbg-|\bshadow\b|\brounded\b/);
		expect(row?.querySelector('article')).toBeNull();
		expect(row?.querySelector('[data-slot="chat-event-card"]')).toBeNull();
		expect(row?.querySelector('[aria-expanded]')).toBeNull();
		expect(row?.className).not.toMatch(/\bborder\b|\bshadow\b|\brounded/);
		expect(screen.queryByRole('button', { name: 'Thinking' })).toBeNull();
		fireEvent.click(hint!);
		expect(row?.querySelector('strong')?.textContent).toBe('setup');
	});

	it('stays distinct from Thinking and Assistant and never hides when Show thinking toggles', async () => {
		const content = '**Same formatted words**';
		const thinking = new ThinkingMessage(TS, 'Private reasoning');
		const progress = new AssistantProgressMessage(TS, content);
		const assistant = new AssistantMessage(TS, content);

		const { container, rerender } = render(ConversationMessageHost, {
			message: thinking,
			showThinking: false,
		});
		expect(container.querySelector('[data-chat-message-type="thinking"]')).toBeNull();

		await rerender({ message: progress, showThinking: false });
		expect(container.querySelector('[data-chat-message-type="assistant-progress"]')).not.toBeNull();
		expect(screen.getByText(SUMMARIZED_NOTE)).toBeTruthy();

		await rerender({ message: thinking, showThinking: true });
		const thinkingButton = screen.getByRole('button', { name: 'Thinking' });
		expect(thinkingButton.getAttribute('aria-expanded')).toBe('true');
		expect(container.querySelector('[data-slot="chat-event-card"]')).not.toBeNull();
		expect(screen.queryByText(SUMMARIZED_NOTE)).toBeNull();

		await rerender({ message: progress, showThinking: true });
		expect(container.querySelector('[data-chat-message-type="assistant-progress"]')).not.toBeNull();
		expect(screen.queryByRole('button', { name: 'Thinking' })).toBeNull();

		await rerender({ message: assistant, showThinking: true });
		expect(container.querySelector('[data-chat-message-type="assistant-message"]')).not.toBeNull();
		expect(container.querySelector('strong')?.textContent).toBe('Same formatted words');
		expect(screen.queryByText(SUMMARIZED_NOTE)).toBeNull();
		expect(container.querySelector('[data-slot="assistant-progress-hint"]')).toBeNull();
	});

	it('offers message actions including copy, context menu and fork at message, without question, script or command controls', async () => {
		const parsed = parseChatMessage({
			type: 'assistant-progress',
			timestamp: TS,
			content: 'Condensed note with <garcon-get-chat-id /> markup',
			questions: {
				questions: [
					{
						id: 'sneaky-question',
						header: 'Question',
						prompt: 'Sneaky question prompt',
						options: [{ id: 'opt-1', label: 'Yes' }],
					},
				],
			},
		});
		expect(parsed).toBeInstanceOf(AssistantProgressMessage);

		const onForkChat = vi.fn();
		const onGenerateTitleFromMessage = vi.fn();
		const openNewChatDialog = vi.fn();
		const { container } = render(ConversationMessageHost, {
			message: parsed!,
			forkUpToSeq: 9,
			onForkChat,
			onGenerateTitleFromMessage,
			openNewChatDialog,
		});

		expect(container.querySelector('[data-async-questions]')).toBeNull();
		expect(screen.queryByText('Sneaky question prompt')).toBeNull();
		expect(container.querySelector('garcon-get-chat-id')).toBeNull();

		const menuButton = screen.getByRole('button', { name: 'More message actions' });
		await fireEvent.click(menuButton);
		await screen.findByRole('menu');
		const labels = screen.getAllByRole('menuitem').map((item) => item.textContent?.trim());
		expect(labels).toContain('Copy text');
		expect(labels).toContain('Select text');
		expect(labels).toContain('Fork at message');
		expect(labels).toContain('Send to new session');
		expect(labels).toContain('Generate title from message');
		expect(labels).not.toContain('Answer questions');

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Copy text' }));
		expect(copyToClipboard).toHaveBeenCalledWith(
			'Condensed note with <garcon-get-chat-id /> markup',
		);

		await fireEvent.contextMenu(container.querySelector('[data-slot="context-menu-trigger"]')!);
		await screen.findByRole('menu');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Fork at message' }));
		expect(onForkChat).toHaveBeenCalledWith(9);

		await fireEvent.contextMenu(container.querySelector('[data-slot="context-menu-trigger"]')!);
		await screen.findByRole('menu');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Send to new session' }));
		expect(openNewChatDialog).toHaveBeenCalledWith({
			prefill: 'Condensed note with <garcon-get-chat-id /> markup',
		});

		expect(screen.queryByRole('button', { name: /^Approve/i })).toBeNull();
		expect(screen.queryByRole('button', { name: /^Run\b/i })).toBeNull();
		expect(container.querySelector('[data-slot="chat-event-card"]')).toBeNull();
	});
});
