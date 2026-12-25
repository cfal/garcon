import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AssistantMessage, BashToolUseMessage, CommandOutputMessage, CommandResultMessage, UserMessage } from '$shared/chat-types';
import * as context from '$lib/context';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
import ConversationMessageHost from './ConversationMessageHost.svelte';

const copyToClipboard = vi.hoisted(() => vi.fn().mockResolvedValue(true));
vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));

const appCss = readFileSync('src/app.css', 'utf8');

function selectIn(element: HTMLElement, text: string): void {
	const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
	let node = walker.nextNode();
	while (node && !(node.textContent ?? '').includes(text)) node = walker.nextNode();
	if (!node) throw new Error(`no text node containing ${text}`);
	const start = (node.textContent ?? '').indexOf(text);
	const selection = window.getSelection();
	const range = document.createRange();
	range.setStart(node, start);
	range.setEnd(node, start + text.length);
	selection?.removeAllRanges();
	selection?.addRange(range);
}

function menuItemLabels(): (string | undefined)[] {
	return screen.getAllByRole('menuitem').map((item) => item.textContent?.trim());
}

describe('ConversationMessage actions', () => {
	it('renders durable Markdown notes while retaining literal input semantics', async () => {
		const content = '**Synthetic note**\n<script>throw new Error("inert")</script>';
		const { container } = render(ConversationMessageHost, { message: new UserMessage(
			'2026-01-01T00:00:00Z', content, undefined, { contentMode: 'literal', contentFormat: 'markdown' },
		) });
		await waitFor(() => expect(container.querySelector('strong')?.textContent).toBe('Synthetic note'));
		expect(container.querySelector('script')).toBeNull();
	});

	it.each([
		{ user: true, ordinal: 7, available: true },
		{ user: true, ordinal: undefined, available: false },
		{ user: false, ordinal: 7, available: false },
	])('offers Clear before only for durable user messages: %j', async ({ user, ordinal, available }) => {
		const onClearBefore = vi.fn();
		render(ConversationMessageHost, {
			message: user ? new UserMessage('2026-01-01T00:00:00Z', 'synthetic input') : new AssistantMessage('2026-01-01T00:00:00Z', 'synthetic output'),
			forkUpToSeq: ordinal, onClearBefore,
		});
		await fireEvent.contextMenu(document.querySelector('[data-slot="context-menu-trigger"]')!);
		await screen.findByRole('menu');
		if (!available) {
			expect(screen.queryByRole('menuitem', { name: 'Clear before message' })).toBeNull();
			return;
		}
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Clear before message' }));
		expect(onClearBefore).toHaveBeenCalledWith(ordinal);
	});
	it.each(['stdout', 'stderr'] as const)('renders plain %s in the shared fenced-code component', (channel) => {
		const content = '```\n**literal** <garcon-get-chat-id />\n';
		const { container } = render(ConversationMessageHost, { message: new CommandOutputMessage(
			'2026-01-01T00:00:00Z', 'command-1', channel, 'plain', content, { executorId: 'local', projectPath: '/project' },
		) });
		expect(container.querySelector('.markdown-code-block pre')?.textContent).toBe(content);
		expect(container.querySelector('strong')).toBeNull();
	});

	it('renders opted-in stdout as Markdown instead of a plain code block', async () => {
		const { container } = render(ConversationMessageHost, { message: new CommandOutputMessage(
			'2026-01-01T00:00:00Z', 'command-1', 'stdout', 'markdown', '**formatted**', { executorId: 'local', projectPath: '/project' },
		) });
		await waitFor(() => expect(container.querySelector('strong')?.textContent).toBe('formatted'));
		expect(container.querySelector('.markdown-code-block')).toBeNull();
	});

	it('renders literal source and plain output without Markdown interpretation', () => {
		const content = '  **literal**\n<garcon-get-chat-id />\n';
		for (const message of [
			new UserMessage('2026-01-01T00:00:00Z', content, undefined, { contentMode: 'literal' }),
			new CommandOutputMessage('2026-01-01T00:00:00Z', 'command-1', 'stdout', 'plain', content, { executorId: 'local', projectPath: '/project' }),
		]) {
			const { container, unmount } = render(ConversationMessageHost, { message });
			expect(container.querySelector('pre')?.textContent).toBe(content);
			expect(container.querySelector('strong')).toBeNull();
			unmount();
		}
	});

	it('renders retained command status independently of presentation-only rows', () => {
		const { container } = render(ConversationMessageHost, { message: new CommandResultMessage('2026-01-01T00:00:00Z', 'command-1', {
			outcome: 'failed', exitCode: 7, signal: null, capture: 'complete', cwd: { kind: 'reported', path: '/project' },
		}) });
		expect(container.querySelector('[data-chat-message-type="command-result"]')).not.toBeNull();
		expect(screen.getByText('Exit 7')).toBeTruthy();
		expect(screen.getByText('Exit 7').closest('article')?.className).toContain('border-status-error-border');
		expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
	});
	afterEach(() => {
		cleanup();
		window.getSelection()?.removeAllRanges();
	});

	it('exposes the canonical transcript row identity without adding a wrapper', () => {
		const { container } = render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', 'user text'),
			rowId: 'pending:request-1',
		});

		const row = container.querySelector('[data-chat-row-id="pending:request-1"]');
		expect(row).toBe(container.firstElementChild);
	});

	it.each([
		new UserMessage('', 'Synthetic input'),
		new AssistantMessage('', 'Synthetic response'),
	])('mounts a $type without writing unopened actions into the document body', async (message) => {
		const existing = new Set(document.body.childNodes);
		const { container } = render(ConversationMessageHost, { message });
		expect(container.querySelector('[data-chat-message-type]')?.textContent).toContain(message.content);
		const outsideRow = [...document.body.childNodes].filter(node => node !== container && !existing.has(node));
		expect(outsideRow).toHaveLength(0);

		await fireEvent.click(screen.getByRole('button', { name: 'More message actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Select text' }));
		const dialog = await screen.findByRole('dialog');
		expect(container.contains(dialog)).toBe(false);
		expect(dialog.textContent).toContain(message.content);
	});

	it('renders the assistant message action button as a compact overlay', () => {
		const { container } = render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		const button = screen.getByRole('button', { name: 'More message actions' });
		expect(trigger.className).toContain('assistant-message-context-target');
		expect(trigger.className).toContain('w-full');
		expect(trigger.className).toContain('py-1');
		expect(trigger.className).not.toContain('-mx-1.5');
		expect(trigger.className).not.toContain('px-1.5');
		expect(appCss).toMatch(
			/\.assistant-message-context-target\[data-state='open'\]\s*\{\s*border-radius:\s*0;/,
		);
		expect(appCss).toMatch(
			/\.chat-message-context-target\[data-state='open'\] \.chat-message-action-button\s*\{\s*display:\s*none;/,
		);
		expect(appCss).not.toContain(
			'.chat-message-action-button {\n\t\t\tdisplay: inline-flex;\n\t\t\topacity: 1;',
		);
		expect(button.className).toContain('chat-message-action-button');
		expect(button.className).toContain('absolute');
		expect(button.className).toContain('-bottom-1');
		expect(button.parentElement?.className).not.toContain('min-h-8');
		expect(container.querySelector('.message-menu-actions')).toBeNull();
	});

	it('renders the user message action button in a height-neutral accessory rail', async () => {
		const { container } = render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', 'user text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		const button = screen.getByRole('button', { name: 'More message actions' });
		const rail = container.querySelector('.user-message-accessory-rail') as HTMLElement;
		expect(trigger.className).toContain('user-message-context-target');
		expect(trigger.className).toContain('data-[state=open]:bg-user-bubble-selected');
		expect(trigger.classList.contains('selection:bg-user-bubble-foreground')).toBe(true);
		expect(trigger.classList.contains('selection:text-user-bubble')).toBe(true);
		expect(trigger.className).toContain('rounded-xl');
		expect(trigger.className).toContain('border');
		expect(trigger.className).toContain('border-border');
		expect(trigger.className).toContain('px-3');
		expect(trigger.className).toContain('py-2');
		expect(trigger.className).not.toContain('rounded-2xl');
		expect(trigger.className).not.toContain('rounded-bl-md');
		expect(trigger.className).not.toContain('sm:px-4');
		expect(container.querySelector('.text-user-bubble-timestamp')).toBeNull();
		expect(button.className).toContain('chat-message-action-button');
		expect(button.className).toContain('absolute');
		expect(button.className).toContain('bottom-0');
		expect(button.className).toContain('right-0');
		expect(button.parentElement).toBe(rail);
		expect(rail.className).toContain('relative');
		expect(rail.className).toContain('w-3.5');
		expect(rail.className).not.toMatch(/(?:^|\s)(?:h|min-h)-/);
		expect(trigger.innerHTML).not.toContain('pr-8');
		expect(appCss).toMatch(
			/\.user-message-row\[data-message-menu-open='true'\] \.chat-message-action-button\s*\{\s*display:\s*none;/,
		);
		expect(container.querySelector('.message-menu-actions')).toBeNull();

		await fireEvent.click(button);
		expect(await screen.findByRole('menuitem', { name: 'Copy text' })).toBeTruthy();
	});

	it('styles the complete presented user message without changing ordinary bubbles', () => {
		const { container } = render(ConversationMessageHost, {
			message: new UserMessage(
				'2026-06-27T00:00:00.000Z',
				'**Body** only',
				undefined,
				undefined,
				{ origin: 'cli', style: 'info', title: 'Deployment context' },
			),
		});

		const bubble = container.querySelector<HTMLElement>(
			'[data-user-message-presentation="info"]',
		);
		expect(bubble?.textContent).toContain('CLI info');
		expect(bubble?.textContent).toContain('Deployment context');
		expect(bubble?.classList.contains('bg-status-neutral/25')).toBe(true);
		expect(bubble?.classList.contains('text-status-neutral-foreground')).toBe(true);
		expect(bubble?.className).not.toContain('data-[state=open]:bg-user-bubble-selected');
		expect(bubble?.classList.contains('selection:bg-user-bubble-foreground')).toBe(false);
		expect(bubble?.classList.contains('selection:text-user-bubble')).toBe(false);
		expect(screen.getByText('CLI info').className).toContain('sr-only');
		expect(container.querySelector('.cli-row-message')).toBeNull();
		expect(container.querySelector('[role="alert"]')).toBeNull();
		expect(screen.getByText('Body')).toBeTruthy();
	});

	it('omits the resting shadow only from ordinary user bubbles', async () => {
		const at = '2026-01-01T00:00:00Z';
		const ordinary = new UserMessage(at, 'Synthetic input');
		const { container, rerender } = render(ConversationMessageHost, { message: ordinary });
		const bubble = () => container.querySelector<HTMLElement>('.user-message-context-target')!;
		for (const presentation of [
			{ origin: 'cli', style: 'info' },
			{ origin: 'cli', style: 'custom', customStyle: { lightAccent: '#123456', darkAccent: '#abcdef' } },
			{ origin: 'cli', disclosure: 'collapsed' },
		] as const) {
			await rerender({ message: new UserMessage(at, 'Synthetic input', undefined, undefined, presentation) });
			expect(bubble().classList.contains('shadow-sm')).toBe(true);
		}
		await rerender({ message: ordinary });
		expect(bubble().dataset.state).toBe('closed');
		expect(bubble().classList.contains('shadow-sm')).toBe(false);
		await fireEvent.contextMenu(bubble());
		expect(bubble().dataset.state).toBe('open');
		expect(bubble().classList.contains('data-[state=open]:shadow-sm')).toBe(true);
	});

	it('gives non-image attachments their own selection surface', () => {
		render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', 'Attached document', [
				{ name: 'document.txt', data: 'data:text/plain;base64,Zml4dHVyZQ==' },
			]),
		});

		expect(screen.getByText('document.txt').closest('.user-message-attachment')).not.toBeNull();
	});

	it('styles a complete custom user message with both theme accents', () => {
		const { container } = render(ConversationMessageHost, {
			message: new UserMessage(
				'2026-06-27T00:00:00.000Z',
				'Custom body',
				undefined,
				undefined,
				{
					origin: 'cli',
					style: 'custom',
					customStyle: { lightAccent: '#7c3aed', darkAccent: '#c4b5fd' },
					title: 'Custom context',
				},
			),
		});

		const bubble = container.querySelector<HTMLElement>(
			'[data-user-message-presentation="custom"]',
		);
		expect(bubble?.classList.contains('cli-presentation-custom')).toBe(true);
		const row = bubble?.closest<HTMLElement>('.user-message-row');
		expect(row?.style.getPropertyValue('--cli-presentation-accent-light')).toBe('#7c3aed');
		expect(row?.style.getPropertyValue('--cli-presentation-accent-dark')).toBe('#c4b5fd');
		expect(bubble?.textContent).toContain('Custom context');
		expect(bubble?.textContent).toContain('Custom body');
	});

	it('renders tool rows synchronously without an await placeholder', () => {
		render(ConversationMessageHost, {
			message: new BashToolUseMessage('2026-06-27T00:00:00.000Z', 'tool-1', 'echo hello'),
		});

		expect(screen.getByText('echo hello')).toBeTruthy();
	});

	it('sends assistant raw text to a new session from the message menu', async () => {
		const openNewChatDialog = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', '**raw** text'),
			openNewChatDialog,
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Send to new session' }));

		expect(openNewChatDialog).toHaveBeenCalledWith({ prefill: '**raw** text' });
	});

	it('orders message menu actions and forks at the clicked message sequence', async () => {
		const onForkChat = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
			forkUpToSeq: 9,
			onForkChat,
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		const labels = (await screen.findAllByRole('menuitem')).map((item) => item.textContent?.trim());
		expect(labels).toEqual(['Copy text', 'Select text', 'Fork at message', 'Send to new session']);
		const menuParts = Array.from(
			document.querySelector<HTMLElement>('[data-slot="context-menu-content"]')?.children ?? [],
		).map((item) =>
			item.getAttribute('data-slot') === 'context-menu-separator'
				? 'separator'
				: item.textContent?.trim(),
		);
		expect(menuParts).toEqual([
			'Copy text',
			'Select text',
			'separator',
			'Fork at message',
			'Send to new session',
		]);

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Fork at message' }));

		expect(onForkChat).toHaveBeenCalledWith(9);
	});

	it('shows generate title from message at the bottom for durable user messages', async () => {
		const onGenerateTitleFromMessage = vi.fn();
		render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', 'user text'),
			forkUpToSeq: 9,
			onGenerateTitleFromMessage,
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		const labels = (await screen.findAllByRole('menuitem')).map((item) => item.textContent?.trim());
		expect(labels.at(-1)).toBe('Generate title from message');
		const menuParts = Array.from(
			document.querySelector<HTMLElement>('[data-slot="context-menu-content"]')?.children ?? [],
		).map((item) =>
			item.getAttribute('data-slot') === 'context-menu-separator'
				? 'separator'
				: item.textContent?.trim(),
		);
		expect(menuParts.at(-2)).toBe('separator');
		expect(menuParts.at(-1)).toBe('Generate title from message');

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Generate title from message' }));

		expect(onGenerateTitleFromMessage).toHaveBeenCalledWith('user text', 9);
	});

	it.each([
		new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
		new UserMessage('2026-06-27T00:00:00.000Z', 'printf source', undefined, { contentMode: 'literal' }),
		new CommandOutputMessage('2026-06-27T00:00:00.000Z', 'command-1', 'stdout', 'plain', 'command output', { executorId: 'local', projectPath: '/project' }),
	])('offers explicit title generation for durable $type', async (message) => {
		const onGenerateTitleFromMessage = vi.fn();
		render(ConversationMessageHost, {
			message,
			forkUpToSeq: 9,
			onGenerateTitleFromMessage,
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		const labels = (await screen.findAllByRole('menuitem')).map((item) => item.textContent?.trim());
		expect(labels.at(-1)).toBe('Generate title from message');
		const menuParts = Array.from(
			document.querySelector<HTMLElement>('[data-slot="context-menu-content"]')?.children ?? [],
		).map((item) =>
			item.getAttribute('data-slot') === 'context-menu-separator'
				? 'separator'
				: item.textContent?.trim(),
		);
		expect(menuParts.at(-2)).toBe('separator');
		expect(menuParts.at(-1)).toBe('Generate title from message');

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Generate title from message' }));

		expect(onGenerateTitleFromMessage).toHaveBeenCalledWith(message.content, 9);
	});

	it('does not show generate title from message for user rows without a sequence', async () => {
		render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', 'user text'),
			onGenerateTitleFromMessage: vi.fn(),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		expect(screen.queryByRole('menuitem', { name: 'Generate title from message' })).toBeNull();
	});

	it('does not show generate title from message for assistant rows without a sequence', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
			onGenerateTitleFromMessage: vi.fn(),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		expect(screen.queryByRole('menuitem', { name: 'Generate title from message' })).toBeNull();
	});

	it('disables message fork while keeping it visible when running fork is unsupported', async () => {
		const onForkChat = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
			forkUpToSeq: 9,
			onForkChat,
			canForkAtMessageNow: false,
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		const forkItem = await screen.findByRole('menuitem', { name: 'Fork at message' });
		expect(forkItem.hasAttribute('data-disabled')).toBe(true);

		await fireEvent.click(forkItem);
		expect(onForkChat).not.toHaveBeenCalled();
	});

	it('marks the message context target open while the menu is visible', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);

		await waitFor(() => {
			expect(trigger.getAttribute('data-state')).toBe('open');
		});
	});

	it('returns registry Escape to the current opener on a repeated context menu', async () => {
		const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
		using layerContext = vi.spyOn(context, 'getOptionalTransientLayers');
		layerContext.mockReturnValue(layers);
		render(ConversationMessageHost, {
			message: new AssistantMessage(
				'', '[First](https://example.test/a) [Second](https://example.test/b)',
			),
		});
		const first = screen.getByRole('link', { name: 'First' });
		const second = screen.getByRole('link', { name: 'Second' });
		const more = screen.getByRole('button', { name: 'More message actions' });
		async function openAndEscape(link: HTMLElement): Promise<void> {
			link.focus();
			await fireEvent.click(more);
			(await screen.findByRole('menuitem', { name: 'Copy text' })).focus();
			expect(layers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(true);
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		}
		await openAndEscape(first);
		expect(document.activeElement).toBe(first);
		const staleFocus = vi.fn();
		first.addEventListener('focus', staleFocus);
		await openAndEscape(second);
		expect(staleFocus).not.toHaveBeenCalled();
		expect(document.activeElement).toBe(second);

		await fireEvent.click(more);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Select text' }));
		const dialog = await screen.findByRole('dialog');
		await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
		expect(staleFocus).not.toHaveBeenCalled();
	});

	it('closes the message menu on the first outside touch pointerdown', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);
		await waitFor(() => {
			expect(trigger.getAttribute('data-state')).toBe('open');
		});

		await fireEvent.pointerDown(document.body, { pointerType: 'touch' });

		await waitFor(() => {
			expect(trigger.getAttribute('data-state')).toBe('closed');
		});
	});

	it('opens the message menu after the shortened touch long press', async () => {
		vi.useFakeTimers();
		try {
			render(ConversationMessageHost, {
				message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'assistant text'),
			});

			const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
			await fireEvent.pointerDown(trigger, {
				pointerType: 'touch',
				clientX: 24,
				clientY: 36,
			});
			await vi.advanceTimersByTimeAsync(249);
			expect(trigger.getAttribute('data-state')).toBe('closed');
			await vi.advanceTimersByTimeAsync(1);
			expect(trigger.getAttribute('data-state')).toBe('open');
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it.each([
		{ pointerType: 'touch', message: new AssistantMessage('2026-01-01T00:00:00.000Z', 'Synthetic output') },
		{ pointerType: 'pen', message: new UserMessage('2026-01-01T00:00:00.000Z', 'Synthetic input') },
	])('cancels pending $pointerType menus across hide and reveal', async ({ pointerType, message }) => {
		vi.useFakeTimers();
		try {
			const { rerender } = render(ConversationMessageHost, { message });
			const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
			await fireEvent.pointerDown(trigger, { pointerType, clientX: 24, clientY: 36 });
			await rerender({ message, isVisible: false });
			await fireEvent.contextMenu(trigger);
			expect(trigger.getAttribute('data-state')).toBe('closed');
			await rerender({ message, isVisible: true });
			await vi.advanceTimersByTimeAsync(800);
			expect(trigger.getAttribute('data-state')).toBe('closed');
			await fireEvent.contextMenu(trigger);
			expect(trigger.getAttribute('data-state')).toBe('open');
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('lets markdown links handle touch without opening the message menu', async () => {
		vi.useFakeTimers();
		try {
			render(ConversationMessageHost, {
				message: new AssistantMessage('2026-06-27T00:00:00.000Z', '[example](https://example.com)'),
			});

			const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
			const link = screen.getByRole('link', { name: 'example' });
			await fireEvent.pointerDown(link, {
				pointerType: 'touch',
				clientX: 24,
				clientY: 36,
			});
			await vi.advanceTimersByTimeAsync(760);

			expect(trigger.getAttribute('data-state')).toBe('closed');
			expect(link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))).toBe(
				true,
			);
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('opens the text selection dialog with assistant text in a selectable surface', async () => {
		const text = 'hello\nworld';
		window.getSelection()?.removeAllRanges();
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', text),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Select text' }));

		const textSurface = await screen.findByRole('region', {
			name: 'Select text',
		});
		expect(textSurface.textContent).toBe(text);
		expect(textSurface.className).toContain('select-text');
		expect(textSurface.className).not.toContain('chat-mobile-compact-textarea');
		expect(textSurface.classList.contains('typography-chat-source')).toBe(true);
		expect(window.getSelection()?.toString()).not.toBe(text);

		await fireEvent.click(screen.getByRole('button', { name: 'Select All' }));

		expect(window.getSelection()?.toString()).toBe(text);
	});

	it('opens the text selection dialog with user text in a selectable surface', async () => {
		const text = 'user text';
		render(ConversationMessageHost, {
			message: new UserMessage('2026-06-27T00:00:00.000Z', text),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		await fireEvent.contextMenu(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Select text' }));

		const textSurface = await screen.findByRole('region', {
			name: 'Select text',
		});
		expect(textSurface.textContent).toBe(text);
		expect(textSurface.className).toContain('select-text');
	});

	it('swaps copy text for selection actions when the selection is inside the message', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'selected text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		selectIn(trigger, 'selected text');
		await fireEvent.contextMenu(trigger);

		expect(await screen.findByRole('menuitem', { name: 'Copy selection' })).toBeTruthy();
		expect(menuItemLabels()).toEqual([
			'Copy selection',
			'Quote selection',
			'Select text',
			'Send to new session',
		]);
	});

	it('copies the snapshotted selection even after the live selection changes', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'selected text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		selectIn(trigger, 'selected text');
		await fireEvent.contextMenu(trigger);
		await screen.findByRole('menuitem', { name: 'Copy selection' });
		window.getSelection()?.removeAllRanges();

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Copy selection' }));

		expect(copyToClipboard).toHaveBeenCalledWith('selected text');
	});

	it('quotes the selection into the chat draft and repeats on request', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'selected text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		selectIn(trigger, 'selected text');
		await fireEvent.contextMenu(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Quote selection' }));

		const preview = screen.getByTestId('draft-preview');
		expect(preview.textContent).toBe('> selected text\n\n');

		selectIn(trigger, 'selected text');
		await fireEvent.contextMenu(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Quote selection' }));

		expect(preview.textContent).toBe('> selected text\n\n> selected text\n\n');
	});

	it('keeps the plain message menu when the selection is outside the message', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage('2026-06-27T00:00:00.000Z', 'selected text'),
		});

		const trigger = document.querySelector('[data-slot="context-menu-trigger"]') as HTMLElement;
		const outside = document.createElement('div');
		outside.textContent = 'elsewhere';
		document.body.append(outside);
		selectIn(outside, 'elsewhere');
		await fireEvent.contextMenu(trigger);
		outside.remove();

		expect(await screen.findByRole('menuitem', { name: 'Copy text' })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: 'Quote selection' })).toBeNull();
	});
});
