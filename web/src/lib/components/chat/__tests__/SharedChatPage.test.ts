import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import SharedChatPageTestHost from './SharedChatPageTestHost.svelte';
import { CollapsibleBodyLayoutHarness } from '../transcript/__tests__/collapsible-body-layout-harness.js';
import * as sharesApi from '$lib/api/shares';
import type { GetSharedChatResponse } from '$shared/share-types';
import { ApiError } from '$lib/api/client';
import { AgentSwitchMessage, AssistantMessage, AssistantProgressMessage, BackgroundTaskToolUseMessage, UserMessage, ThinkingMessage, CommandOutputMessage, CommandResultMessage, PermissionExpiredMessage, ScheduleToolUseMessage, ToolResultMessage } from '$shared/chat-types';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { AntigravityExitPlanModeToolUseMessage } from '$shared/chat-types';

vi.mock('$lib/api/shares', () => ({
	getSharedChat: vi.fn(),
}));

function response(
	contents: string[],
	start: number,
	totalMessages = 250,
	pageOverrides: Partial<GetSharedChatResponse['page']> = {},
): GetSharedChatResponse {
	return {
		snapshot: {
			shareToken: 'share-token',
			title: 'Large shared chat',
			agentId: 'codex',
			model: 'gpt-5',
			sharedAt: pageOverrides.snapshotVersion ?? '2025-01-02T03:04:05.000Z',
			messages: contents.map((content, index) => ({
				type: 'assistant-message',
				timestamp: `2025-01-02T03:05:${String(index).padStart(2, '0')}.000Z`,
				content,
			})),
		},
		page: {
			snapshotVersion: '2025-01-02T03:04:05.000Z',
			totalMessages,
			start,
			end: start + contents.length,
			nextBefore: start > 0 ? start : null,
			...pageOverrides,
		},
	};
}

const SCRIPT_VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const SCRIPT_TOOL_ID = `garcon-script:${SCRIPT_VIEW}`;

function scriptUse(source: unknown = { unavailable: 'redacted' }) {
	return {
		type: 'garcon-script-tool-use',
		timestamp: '2025-01-02T03:04:59.000Z',
		toolId: SCRIPT_TOOL_ID,
		source,
		kind: 'ordinary',
	};
}

function scriptResult(overrides: Record<string, unknown> = {}) {
	const content = {
		type: 'garcon-script-result',
		requestViewId: SCRIPT_VIEW,
		requestOrdinal: 2,
		status: 'ok',
		returnKind: 'silent',
		effectCount: 0,
		...overrides,
	};
	return {
		type: 'tool-result',
		timestamp: '2025-01-02T03:05:00.000Z',
		toolId: SCRIPT_TOOL_ID,
		content,
		isError: content.status === 'error',
	};
}

function scriptUpdate(overrides: Record<string, unknown> = {}) {
	return {
		type: 'garcon-script-update',
		timestamp: '2025-01-02T03:05:01.000Z',
		toolId: SCRIPT_TOOL_ID,
		updateId: 'update-1',
		kind: 'child',
		status: 'ok',
		count: 0,
		requestViewId: SCRIPT_VIEW,
		requestOrdinal: 2,
		...overrides,
	};
}

describe('SharedChatPage', () => {
	let collapsibleLayout: CollapsibleBodyLayoutHarness;

	beforeEach(() => {
		collapsibleLayout = new CollapsibleBodyLayoutHarness();
		collapsibleLayout.install();
		vi.clearAllMocks();
		vi.stubGlobal('scrollTo', vi.fn());
		vi.stubGlobal(
			'matchMedia',
			vi.fn(() => ({
				matches: false,
				addEventListener: vi.fn(),
				removeEventListener: vi.fn(),
			})),
		);
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
	});

	it('reveals a cross-page schedule result without counting it as growth above the reader', async () => {
		const newest = response(['', '', '', ''], 1, 5);
		newest.snapshot.messages = [
			new UserMessage('', 'Reading here'),
			new ToolResultMessage('', 'cron', { raw: 'Created', toolUseResult: { id: 'synthetic-job' } }, false),
			new ScheduleToolUseMessage('', 'cron', { action: 'list' }),
			new ToolResultMessage('', 'cron', { items: [] }, false),
		];
		const older = response([''], 0, 5);
		older.snapshot.messages = [new ScheduleToolUseMessage('', 'cron', { action: 'cron', expression: '* * * * *', prompt: 'Check' })];
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(newest).mockResolvedValueOnce(older);
		render(SharedChatPageTestHost);
		await screen.findByText('List scheduled jobs');
		expect(screen.queryByRole('button', { name: /Details/ })).toBeNull();
		const anchor = screen.getByText('Reading here').closest('.chat-message')!;
		vi.spyOn(anchor, 'getBoundingClientRect').mockImplementation(() =>
			new DOMRect(0, document.getElementById('shared-result-2') ? 150 : 100, 200, 40));
		vi.spyOn(window, 'scrollY', 'get').mockReturnValue(200);
		vi.spyOn(document.documentElement, 'scrollHeight', 'get').mockReturnValueOnce(1000).mockReturnValue(1100);
		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));
		await waitFor(() => expect(window.scrollTo).toHaveBeenLastCalledWith({ top: 250, behavior: 'instant' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Details/ }));
		expect(screen.getByText(/synthetic-job/).textContent).toContain('Created');
	});

	it('does not pair a result from a new binding with an outstanding timer before a handoff', async () => {
		const page = response([], 0, 6);
		page.snapshot.messages = [
			new ScheduleToolUseMessage('', 'done', { action: 'list' }),
			new ToolResultMessage('', 'done', { raw: 'Earlier schedule result' }, false),
			new ScheduleToolUseMessage('', 'same', { action: 'wakeup', delaySeconds: 60, prompt: 'Check' }),
			new AgentSwitchMessage('', 'antigravity', 'antigravity', undefined, undefined, 'local', 'remote'),
			new BackgroundTaskToolUseMessage('', 'same', 'list'),
			new ToolResultMessage('', 'same', { raw: 'Unrelated task result' }, false),
		];
		page.page.end = 6;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(page);
		render(SharedChatPageTestHost);
		await screen.findByText('List scheduled jobs');
		const details = screen.getAllByRole('button', { name: /Details/ });
		expect(details).toHaveLength(1);
		await fireEvent.click(details[0]);
		expect(screen.getByText('Earlier schedule result')).toBeTruthy();
	});

	it('shows a failed informational plan result without showing empty successful reports', async () => {
		const page = response(['', '', '', ''], 0, 4);
		page.snapshot.messages = [
			new AntigravityExitPlanModeToolUseMessage('', 'empty', 'First plan'),
			new ToolResultMessage('', 'empty', {}, false),
			new AntigravityExitPlanModeToolUseMessage('', 'failed', 'Second plan'),
			new ToolResultMessage('', 'failed', { raw: 'Plan could not be saved' }, true),
		];
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(page);
		render(SharedChatPageTestHost);
		const disclosure = await screen.findByRole('button', { name: /Error/ });
		await fireEvent.click(disclosure);
		expect(screen.getByText('Plan could not be saved')).toBeTruthy();
		expect(document.getElementById('shared-result-1')).toBeNull();
	});

	it('never attributes a current result to a pending frozen schedule across pages', async () => {
		const newest = response(['', ''], 1, 3);
		newest.snapshot.frozenMessageCount = 1;
		newest.snapshot.messages = [new BackgroundTaskToolUseMessage('', 'reused', 'list'),
			new ToolResultMessage('', 'reused', { raw: 'Current task list' }, false)];
		const older = response([''], 0, 3);
		older.snapshot.frozenMessageCount = 1;
		older.snapshot.messages = [new ScheduleToolUseMessage('', 'reused', { action: 'list' })];
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(newest).mockResolvedValueOnce(older);
		render(SharedChatPageTestHost);
		await fireEvent.click(await screen.findByRole('button', { name: 'Load earlier messages' }));
		await screen.findByText('List scheduled jobs');
		expect(document.getElementById('shared-result-2')).toBeNull();
	});

	it('anchors to visible content when an empty permission row precedes a newly paired result', async () => {
		const newest = response(['', '', ''], 1, 4);
		newest.snapshot.messages = [
			new PermissionExpiredMessage('', 'fixture-permission'),
			new ToolResultMessage('', 'cron', { raw: 'Created' }, false),
			new UserMessage('', 'Visible message'),
		];
		const older = response([''], 0, 4);
		older.snapshot.messages = [new ScheduleToolUseMessage('', 'cron', { action: 'list' })];
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(newest).mockResolvedValueOnce(older);
		const { container } = render(SharedChatPageTestHost);
		const visible = (await screen.findByText('Visible message')).closest('.chat-message')!;
		const empty = container.querySelector('.chat-message')!;
		expect(empty).not.toBe(visible);
		const revealed = () => document.getElementById('shared-result-2') !== null;
		vi.spyOn(empty, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, revealed() ? 90 : 60, 200, 0));
		vi.spyOn(visible, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, revealed() ? 180 : 80, 200, 40));
		vi.spyOn(window, 'scrollY', 'get').mockReturnValue(200);
		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));
		await waitFor(() => expect(window.scrollTo).toHaveBeenLastCalledWith({ top: 300, behavior: 'instant' }));
	});

	it('aligns shared user messages from the local preference without remounting', async () => {
		const snapshot = response([], 0, 1);
		snapshot.snapshot.messages = [new UserMessage('2026-01-01T00:00:00.000Z', 'Synthetic prompt')];
		snapshot.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(snapshot);
		const localSettings = createLocalSettingsStore();
		localSettings.userMessageAlignment = 'right';
		const { container } = render(SharedChatPageTestHost, { localSettings });
		await screen.findByText('Synthetic prompt');
		const bubble = container.querySelector('[data-slot="shared-user-message"]');
		const row = bubble?.closest('.chat-message');
		expect(row?.classList.contains('justify-end')).toBe(true);

		localSettings.userMessageAlignment = 'left';
		await tick();
		expect(container.querySelector('[data-slot="shared-user-message"]')).toBe(bubble);
		expect(row?.classList.contains('justify-start')).toBe(true);
		expect(row?.classList.contains('justify-end')).toBe(false);
	});

	it('collapses thinking on the first click and renders only images as images', async () => {
		const snapshot = response([], 0, 2);
		const at = '2026-01-01T00:00:00.000Z';
		snapshot.snapshot.messages = [
			new ThinkingMessage(at, 'Synthetic thought'),
			new UserMessage(at, 'Synthetic prompt', [
				{ name: 'example.png', data: 'data:image/png;base64,AAAA' },
				{ name: 'example.pdf', data: 'data:application/pdf;base64,AAAA', mimeType: 'application/pdf' },
			]),
		];
		snapshot.page.end = 2;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(snapshot);
		render(SharedChatPageTestHost);
		const thinking = await screen.findByRole('button', { name: 'Thinking' });
		expect(thinking.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(thinking);
		expect(thinking.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByText('Synthetic thought')).toBeNull();
		await fireEvent.click(thinking);
		expect(thinking.getAttribute('aria-expanded')).toBe('true');
		expect(screen.getByRole('img', { name: 'example.png' })).toBeTruthy();
		expect(screen.queryByRole('img', { name: 'example.pdf' })).toBeNull();
		expect(screen.getByText('example.pdf')).toBeTruthy();
	});

	it('retains literal source, Markdown stdout, fenced stderr and command outcomes', async () => {
		const snapshot = response([], 0, 4);
		const at = '2026-01-01T00:00:00.000Z';
		snapshot.snapshot.messages = [
			new UserMessage(at, '  **source**\n ', undefined, { contentMode: 'literal' }),
			new CommandOutputMessage(at, 'command-1', 'stdout', 'markdown', '**stdout**', null),
			new CommandOutputMessage(at, 'command-1', 'stderr', 'plain', '**stderr**', null),
			new CommandResultMessage(at, 'command-1', { outcome: 'finished', exitCode: 0, signal: null,
				capture: 'complete', cwd: { kind: 'withheld' } }),
		];
		snapshot.page.end = 4;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(snapshot);
		const { container } = render(SharedChatPageTestHost, { token: 'share-token' });
		await waitFor(() => expect(container.querySelector('strong')?.textContent).toBe('stdout'));
		expect([...container.querySelectorAll('pre')].map(node => node.textContent)).toContain('  **source**\n ');
		expect(container.querySelector('.markdown-code-block pre')?.textContent).toBe('**stderr**');
		expect(screen.queryByText('Completed')).toBeNull();
		expect(container.querySelectorAll('.chat-message')).toHaveLength(3);
	});

	it('renders durable failures once as errors without any lifecycle notice', async () => {
		const snapshot = response([], 0, 2);
		snapshot.snapshot.messages = ['command-1', 'command-2'].map(commandId =>
			new CommandResultMessage('2026-01-01T00:00:00.000Z', commandId, {
				outcome: 'failed', exitCode: 127, signal: null, capture: 'complete',
				cwd: { kind: 'reported', path: '/workspace' },
			}));
		snapshot.page.end = 2;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(snapshot);
		render(SharedChatPageTestHost, { token: 'share-token' });
		const errors = await screen.findAllByText('Exit 127');
		expect(errors).toHaveLength(2);
		for (const error of errors) expect(error.closest('article')?.className).toContain('border-status-error-border');
	});

	it.each(['incomplete', 'duplicate'] as const)('keeps %s command output literal and individually visible', async kind => {
		const at = '2026-01-01T00:00:00.000Z';
		const context = { executorId: 'local', projectPath: '/workspace/original' };
		const messages = [new CommandOutputMessage(at, 'command-1', 'stdout', 'markdown', '**first**', context)];
		if (kind === 'duplicate') messages.push(new CommandOutputMessage(at, 'command-1', 'stdout', 'markdown', '**second**', context, 9));
		const snapshot = response([], 0, messages.length + 1);
		snapshot.snapshot.messages = [...messages, new CommandResultMessage(at, 'command-1', {
			outcome: 'finished', exitCode: 0, signal: null, capture: kind === 'incomplete' ? 'incomplete' : 'complete',
			cwd: { kind: 'reported', path: '/workspace/original' },
		})];
		snapshot.page.end = snapshot.snapshot.messages.length;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(snapshot);
		const { container } = render(SharedChatPageTestHost, { token: 'share-token' });
		await waitFor(() => expect(container.querySelectorAll('.markdown-code-block pre')).toHaveLength(messages.length));
		expect([...container.querySelectorAll('.markdown-code-block pre')].map(node => node.textContent))
			.toEqual(messages.map(message => message.content));
		expect(container.querySelector('strong')).toBeNull();
		if (kind === 'incomplete') expect(screen.getByText(/Output capture incomplete/).closest('article')?.className)
			.toContain('border-status-warning-border');
	});

	it('renders a bounded newest page and prepends older messages on demand', async () => {
		vi.mocked(sharesApi.getSharedChat)
			.mockResolvedValueOnce(response(['newest-1', 'newest-2'], 50))
			.mockResolvedValueOnce(response(['oldest-1', 'oldest-2'], 0));

		render(SharedChatPageTestHost);

		await screen.findByText('newest-1');
		const newestMessage = screen.getByText('newest-1').closest('.chat-message');
		expect(screen.getByText('2 of 250 messages')).toBeTruthy();
		expect(sharesApi.getSharedChat).toHaveBeenNthCalledWith(1, 'share-token');

		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));

		await screen.findByText('oldest-1');
		await waitFor(() => {
			expect(sharesApi.getSharedChat).toHaveBeenNthCalledWith(
				2,
				'share-token',
				50,
				'2025-01-02T03:04:05.000Z',
			);
		});
		expect(screen.getByText('4 of 250 messages')).toBeTruthy();
		expect(screen.getByText('newest-1').closest('.chat-message')).toBe(newestMessage);
		expect(screen.queryByRole('button', { name: 'Load earlier messages' })).toBeNull();
	});

	it('renders a missing share as a terminal not-found state', async () => {
		vi.mocked(sharesApi.getSharedChat).mockRejectedValueOnce(new ApiError(404, 'Not found'));

		render(SharedChatPageTestHost);

		await screen.findByRole('heading', { name: 'Not Found' });
		expect(
			screen.getByText('This shared conversation could not be found or has been revoked.'),
		).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
	});

	it.each([
		['server failure', new ApiError(500, 'Internal Server Error')],
		['network failure', new Error('offline')],
	])('retries the shared view after a %s', async (_label, failure) => {
		vi.mocked(sharesApi.getSharedChat)
			.mockRejectedValueOnce(failure)
			.mockResolvedValueOnce(response(['recovered'], 0, 1, { nextBefore: null }));

		render(SharedChatPageTestHost);

		await screen.findByRole('heading', { name: 'Could not load conversation' });
		expect(
			screen.getByText(
				'This shared conversation could not be loaded. Check your connection and try again.',
			),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await screen.findByText('recovered');
		expect(sharesApi.getSharedChat).toHaveBeenCalledTimes(2);
	});

	it('anchors from the viewport position when an older-page request completes', async () => {
		let resolveOlder!: (value: GetSharedChatResponse) => void;
		vi.mocked(sharesApi.getSharedChat)
			.mockResolvedValueOnce(response(['newest'], 50))
			.mockImplementationOnce(
				() => new Promise<GetSharedChatResponse>((resolve) => (resolveOlder = resolve)),
			);
		const scrollTo = vi.mocked(window.scrollTo);
		let scrollY = 40;
		vi.spyOn(window, 'scrollY', 'get').mockImplementation(() => scrollY);
		vi.spyOn(document.documentElement, 'scrollHeight', 'get')
			.mockReturnValueOnce(1_000)
			.mockReturnValueOnce(1_250);

		render(SharedChatPageTestHost);
		await screen.findByText('newest');
		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));
		await waitFor(() => expect(sharesApi.getSharedChat).toHaveBeenCalledTimes(2));

		scrollY = 275;
		resolveOlder(response(['older'], 0));
		await screen.findByText('older');
		await waitFor(() =>
			expect(scrollTo).toHaveBeenLastCalledWith({ top: 525, behavior: 'instant' }),
		);
	});

	it('restarts from the newest page when a share updates between page requests', async () => {
		vi.mocked(sharesApi.getSharedChat)
			.mockResolvedValueOnce(response(['old-newest'], 50))
			.mockResolvedValueOnce(
				response(['updated-newest'], 70, 270, {
					snapshotVersion: '2025-01-02T04:04:05.000Z',
					reset: true,
				}),
			);

		render(SharedChatPageTestHost);
		await screen.findByText('old-newest');

		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));

		await screen.findByText('updated-newest');
		expect(screen.queryByText('old-newest')).toBeNull();
		expect(screen.getByText('1 of 270 messages')).toBeTruthy();
		await waitFor(() => {
			expect(sharesApi.getSharedChat).toHaveBeenNthCalledWith(
				2,
				'share-token',
				50,
				'2025-01-02T03:04:05.000Z',
			);
		});
	});

	it('renders CLI provenance while retaining generic notice and error paths', async () => {
		const chatRows = response([], 0, 6, { nextBefore: null });
		chatRows.snapshot.messages = [
			{
				type: 'cli-row',
				timestamp: '2025-01-02T03:04:59.000Z',
				content: 'Shared information.',
				title: 'Consultation status',
				presentation: { style: 'info' },
				format: 'plain',
				disclosure: 'collapsed',
			},
			{
				type: 'cli-row',
				timestamp: '2025-01-02T03:05:00.000Z',
				content: 'Shared notice.\nSecond line.',
				title: 'Deployment',
				presentation: { style: 'notice' },
				format: 'plain',
				disclosure: 'expanded',
			},
			{
				type: 'cli-row',
				timestamp: '2025-01-02T03:05:01.000Z',
				content: 'Shared error.',
				title: 'Release validation',
				presentation: { style: 'error' },
				format: 'plain',
				disclosure: 'expanded',
			},
			{
				type: 'transcript-notice',
				timestamp: '2025-01-02T03:05:02.000Z',
				content: 'Internal notice.',
			},
			{
				type: 'error',
				timestamp: '2025-01-02T03:05:03.000Z',
				content: 'Provider error.',
			},
			{
				type: 'cli-row',
				timestamp: '2025-01-02T03:05:04.000Z',
				content: '**Shared custom deployment.**',
				title: 'Custom deployment',
				presentation: {
					style: 'custom',
					customStyle: { lightAccent: '#7c3aed', darkAccent: '#c4b5fd' },
				},
				format: 'markdown',
			},
		];
		chatRows.page.end = 6;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(chatRows);

		const { container } = render(SharedChatPageTestHost);

		const infoCard = (await screen.findByText('Consultation status')).closest('article');
		const noticeCard = screen.getByText('Deployment').closest('article');
		const errorCard = screen.getByText('Release validation').closest('article');
		const customCard = (await screen.findByText('Shared custom deployment.')).closest('article');
		expect(infoCard?.className).toContain('cli-row-message-info');
		expect(infoCard?.className).toContain('border-status-neutral-border');
		const disclosure = screen.getByRole('button', { name: 'Show more' });
		expect(disclosure.getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(disclosure);
		expect(screen.getByRole('button', { name: 'Show less' })).toBeTruthy();
		expect(screen.getByText('CLI info').className).toContain('sr-only');
		expect(noticeCard?.className).toContain('cli-row-message');
		expect(noticeCard?.className).toContain('border-status-info-border');
		expect(screen.getByText('CLI notice').className).toContain('sr-only');
		expect(noticeCard?.querySelector('.whitespace-pre-wrap')?.textContent).toBe(
			'Shared notice.\nSecond line.',
		);
		expect(errorCard?.className).toContain('cli-row-message');
		expect(errorCard?.className).toContain('border-status-error-border');
		expect(screen.getByText('CLI error').className).toContain('sr-only');
		expect(screen.getByText('Internal notice.').closest('article')?.className).toContain(
			'border-status-info-border',
		);
		expect(screen.getByText('Provider error.').closest('article')?.className).toContain(
			'border-status-error-border',
		);
		expect(customCard?.className).toContain('cli-row-message-custom');
		expect(customCard?.className).toContain('cli-presentation-custom');
		expect(customCard?.querySelector('strong')?.textContent).toBe('Shared custom deployment.');
		expect(
			customCard?.parentElement?.style.getPropertyValue('--cli-presentation-accent-light'),
		).toBe('#7c3aed');
		expect(
			customCard?.parentElement?.style.getPropertyValue('--cli-presentation-accent-dark'),
		).toBe('#c4b5fd');
		expect(container.querySelectorAll('article.cli-row-message')).toHaveLength(4);
		expect(screen.getByText('6 of 6 messages')).toBeTruthy();
	});

	it('renders shared handoff summaries as Markdown', async () => {
		const shared = response([], 0, 1, { nextBefore: null });
		shared.snapshot.messages = [
			{
				type: 'transcript-notice',
				timestamp: '2025-01-02T03:05:00.000Z',
				content: '## Current objective\n\nPreserve **typed provenance**.',
				title: 'Handoff summary',
				detail: { type: 'handoff-summary' },
			},
		];
		shared.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);

		await screen.findByText('Handoff summary');

		const disclosure = screen.getByRole('button', { name: 'Show more' });
		expect(disclosure.getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(disclosure);
		expect(screen.getByRole('button', { name: 'Show less' })).toBeTruthy();

		expect(container.querySelector('h2')?.textContent).toBe('Current objective');
		expect(container.querySelector('strong')?.textContent).toBe('typed provenance');
	});

	it('renders shared inter-agent messages as compact neutral Markdown with ID fallbacks', async () => {
		collapsibleLayout.contentHeight = 64;
		const sourceChatId = '1788090107980900';
		const targetChatId = '1788090107980901';
		const shared = response([], 0, 2, { nextBefore: null });
		shared.snapshot.messages = [
			{
				type: 'transcript-notice',
				timestamp: '2025-01-02T03:05:00.000Z',
				content: 'Sent **Markdown** body.',
				detail: {
					type: 'inter-agent-message-outcome',
					results: [{ chatId: targetChatId, status: 'delivered' }],
				},
			},
			{
				type: 'transcript-notice',
				timestamp: '2025-01-02T03:05:01.000Z',
				content: 'Received `Markdown` body.',
				detail: { type: 'inter-agent-message-received', fromChatId: sourceChatId },
			},
		];
		shared.page.end = 2;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);

		await screen.findByText('Sent Message');
		expect(screen.getByText('Received Message')).toBeTruthy();
		expect(screen.getByText(targetChatId)).toBeTruthy();
		expect(screen.getByText(sourceChatId)).toBeTruthy();
		expect(screen.getByText('Markdown', { selector: 'strong' })).toBeTruthy();
		expect(screen.getByText('Markdown', { selector: 'code' })).toBeTruthy();
		const cards = container.querySelectorAll('article.inter-agent-message-card');
		expect(cards).toHaveLength(2);
		for (const card of cards) {
			expect(card.className).toContain('border-status-neutral-border');
			expect(card.className).not.toContain('border-status-info-border');
			expect(card.parentElement?.className).toContain('sm:max-w-[85%]');
		}
		expect(container.querySelector('a[href^="/chat/"]')).toBeNull();
		for (const chatId of [targetChatId, sourceChatId]) {
			const idLabel = screen.getByText(chatId);
			expect(idLabel.className).toContain('truncate');
			expect(idLabel.className).toContain('text-sm');
			expect(idLabel.closest('[data-chat-reference-id]')?.getAttribute('title')).toBe(chatId);
		}
		expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Show less' })).toBeNull();
	});

	it('renders a marked parent reply as a received card on shared chats', async () => {
		const sourceChatId = '1788090107980900';
		const shared = response([], 0, 1, { nextBefore: null });
		shared.snapshot.messages = [{
			type: 'user-message',
			timestamp: '2025-01-02T03:05:00.000Z',
			content: `Reply from child chat ${sourceChatId}:\nShared **reply**`,
			presentation: { origin: 'cli', replyFrom: sourceChatId },
		}];
		shared.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost, {
			chatTitles: { [sourceChatId]: 'Private registry title' },
		});

		await screen.findByText('Received Message');
		expect(screen.getByText('reply', { selector: 'strong' })).toBeTruthy();
		expect(screen.getByText(sourceChatId)).toBeTruthy();
		expect(container.querySelector('article.inter-agent-message-card')).not.toBeNull();
		expect(container.textContent).not.toContain('Reply from child chat');
		expect(container.textContent).not.toContain('Private registry title');
		expect(container.querySelector('a[href^="/chat/"]')).toBeNull();
	});

	it('keeps bare and explicit chat references inert without exposing private titles', async () => {
		const chatId = '1788592720180699';
		const content = `${chatId} [custom](/chat/${chatId})`;
		const shared = response([], 0, 2, { nextBefore: null });
		shared.snapshot.messages = [
			{
				type: 'user-message',
				timestamp: '2025-01-02T03:05:00.000Z',
				content,
			},
			{
				type: 'assistant-message',
				timestamp: '2025-01-02T03:05:01.000Z',
				content,
			},
		];
		shared.page.end = 2;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost, {
			chatTitles: { [chatId]: 'Private registry title' },
		});
		await screen.findAllByText('custom');

		expect(container.querySelector('a[href^="/chat/"]')).toBeNull();
		expect(container.textContent).toContain(chatId);
		expect(container.textContent).toContain('custom');
		expect(container.textContent).not.toContain('Private registry title');
	});

	it('styles the complete shared CLI user message surface', async () => {
		const shared = response([], 0, 1, { nextBefore: null });
		shared.snapshot.messages = [
			{
				type: 'user-message',
				timestamp: '2025-01-02T03:04:59.000Z',
				content: '**Shared deployment.**',
				presentation: {
					origin: 'cli',
					style: 'custom',
					customStyle: { lightAccent: '#7c3aed', darkAccent: '#c4b5fd' },
					title: 'Deployment context',
					disclosure: 'collapsed',
				},
			},
		];
		shared.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);
		await screen.findByText('Shared deployment.');

		const bubble = container.querySelector<HTMLElement>(
			'[data-user-message-presentation="custom"]',
		);
		expect(bubble?.getAttribute('data-slot')).toBe('shared-user-message');
		expect(bubble?.classList.contains('rounded-xl')).toBe(true);
		expect(bubble?.classList.contains('cli-presentation-custom')).toBe(true);
		expect(bubble?.classList.contains('selection:bg-user-bubble-foreground')).toBe(false);
		expect(bubble?.classList.contains('selection:text-user-bubble')).toBe(false);
		expect(bubble?.style.getPropertyValue('--cli-presentation-accent-light')).toBe('#7c3aed');
		expect(bubble?.style.getPropertyValue('--cli-presentation-accent-dark')).toBe('#c4b5fd');
		expect(screen.getByText('CLI custom').className).toContain('sr-only');
		expect(screen.getByText('Deployment context')).toBeTruthy();
		expect(bubble?.querySelector('.collapsible-body-collapsed')).toBeTruthy();
		expect(bubble?.querySelector('.collapsible-body-tall')).toBeNull();
	});

	it('collapses long ordinary user messages and preserves expansion when prepending history', async () => {
		collapsibleLayout.contentHeight = 320;
		const newest = response([], 50, 51);
		newest.snapshot.messages = [
			{
				type: 'user-message',
				timestamp: '2025-01-02T03:05:00.000Z',
				content: '**Long shared prompt**\n\nKeep every detail available.',
			},
		];
		newest.page.end = 51;
		vi.mocked(sharesApi.getSharedChat)
			.mockResolvedValueOnce(newest)
			.mockResolvedValueOnce(response(['Earlier response'], 0, 51, { nextBefore: null }));

		render(SharedChatPageTestHost);
		await screen.findByText('Long shared prompt');
		const bubble = screen.getByText('Long shared prompt').closest('.bg-user-bubble');
		expect(bubble?.classList.contains('selection:bg-user-bubble-foreground')).toBe(true);
		expect(bubble?.classList.contains('selection:text-user-bubble')).toBe(true);
		expect(document.querySelector('.collapsible-body-tall')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Show more' }));
		expect(screen.getByRole('button', { name: 'Show less' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));
		await screen.findByText('Earlier response');
		expect(screen.getByRole('button', { name: 'Show less' })).toBeTruthy();
	});

	it('renders attachments with duplicate filenames', async () => {
		const chatRows = response([], 0, 1, { nextBefore: null });
		chatRows.snapshot.messages = [
			{
				type: 'user-message',
				timestamp: '2025-01-02T03:05:00.000Z',
				content: 'Two screenshots',
				images: [
					{ name: 'image.png', data: 'data:image/png;base64,one' },
					{ name: 'image.png', data: 'data:image/png;base64,two' },
				],
			},
		];
		chatRows.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(chatRows);

		const { container } = render(SharedChatPageTestHost);

		await screen.findByText('Two screenshots');
		expect(container.querySelectorAll('img')).toHaveLength(2);
		expect(screen.queryByText(/Failed to render message/)).toBeNull();
	});

	it('renders redacted script requests and error results without private context or actions', async () => {
		const shared = response([], 0, 2, { nextBefore: null });
		shared.snapshot.messages = [
			scriptUse({ code: 'print("private-secret")' }),
			scriptResult({
				status: 'error',
				returnKind: 'silent',
				effectCount: 1,
				code: 'SYNTAX',
				line: 2,
				denialCause: 'rule',
				executorId: 'private-executor',
				message: 'private-error',
				effects: [{
					kind: 'workspace', operation: 'create_schedule', targetId: 'private-schedule',
					status: 'accepted', callIndex: 0,
				}],
			}),
		];
		shared.page.end = 2;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);

		await waitFor(() =>
			expect(container.querySelector('[data-garcon-script-shared-result]')).toBeTruthy());
		expect(container.querySelectorAll('[data-garcon-script-tool]')).toHaveLength(1);
		expect(container.querySelectorAll('[data-garcon-script-shared-result]')).toHaveLength(1);
		expect(container.querySelector('[data-garcon-script-tool] [data-script-command-status]')).toBeNull();
		expect(container.querySelector('[data-garcon-script-tool] [data-script-command-announcement]')).toBeNull();
		expect(screen.queryByText('Status unavailable')).toBeNull();
		expect(screen.getAllByText('Script source redacted').length).toBeGreaterThan(0);
		expect(screen.getByText('Script failed')).toBeTruthy();
		expect(screen.getByText('A script permission rule denied this operation.')).toBeTruthy();
		expect(container.querySelector('[data-script-denial-action]')).toBeNull();
		expect(screen.getByText('SYNTAX')).toBeTruthy();
		expect(screen.getByText('Line 2')).toBeTruthy();
		expect(screen.getByText('Recorded effects: 1')).toBeTruthy();
		const card = container.querySelector('[data-garcon-script-shared-result]')?.closest('article');
		expect(card?.className).toContain('border-status-error-border');
		expect(container.textContent).not.toContain('private-secret');
		expect(container.textContent).not.toContain('private-executor');
		expect(container.textContent).not.toContain('private-error');
		expect(container.textContent).not.toContain('private-schedule');
		expect(screen.queryByRole('button', { name: 'Load request' })).toBeNull();
		for (const row of container.querySelectorAll('.chat-message')) {
			expect(row.textContent?.trim()).not.toBe('');
		}
	});

	it('renders unknown outcomes, legacy historical results and safe source placeholders', async () => {
		const shared = response([], 0, 3, { nextBefore: null });
		shared.snapshot.messages = [
			scriptUse({ unavailable: 'unavailable' }),
			scriptResult({ status: 'unknown', returnKind: 'silent', effectCount: 2 }),
			scriptResult({ status: 'ok', returnKind: 'historical', effectCount: 0 }),
		];
		shared.page.end = 3;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);

		await waitFor(() =>
			expect(container.querySelectorAll('[data-garcon-script-shared-result]')).toHaveLength(2));
		expect(screen.getAllByText('Script source unavailable').length).toBeGreaterThan(0);
		expect(screen.getByText('Script outcome unknown')).toBeTruthy();
		expect(screen.getByText('Effects may have happened.')).toBeTruthy();
		expect(screen.getByText('Recorded effects: 2')).toBeTruthy();
		expect(screen.getByText('Completed')).toBeTruthy();
		const results = container.querySelectorAll('[data-garcon-script-shared-result]');
		expect(results[0].getAttribute('data-garcon-script-shared-result')).toBe('unknown');
		expect(results[1].getAttribute('data-garcon-script-shared-result')).toBe('ok');
		expect(results[0].closest('article')?.className).toContain('border-status-warning-border');
		expect(results[1].closest('article')?.className).toContain('border-status-neutral-border');
	});

	it('renders child and watch updates once without pairing them into the script command', async () => {
		const shared = response([], 0, 4, { nextBefore: null });
		shared.snapshot.messages = [
			scriptUse(),
			scriptUpdate({ kind: 'child', status: 'ok', count: 2, updateId: 'update-child' }),
			scriptUpdate({ kind: 'watch', status: 'error', count: 1, code: 'TIMEOUT', updateId: 'update-watch' }),
			scriptResult({ status: 'ok', returnKind: 'value', effectCount: 0 }),
		];
		shared.page.end = 4;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(shared);

		const { container } = render(SharedChatPageTestHost);

		await waitFor(() =>
			expect(container.querySelectorAll('[data-garcon-script-update]')).toHaveLength(2));
		expect(container.querySelectorAll('[data-garcon-script-shared-result]')).toHaveLength(1);
		expect(container.querySelectorAll('[data-garcon-script-tool]')).toHaveLength(1);
		const updates = container.querySelectorAll('[data-garcon-script-update]');
		expect(updates[0].getAttribute('data-garcon-script-update')).toBe('ok');
		expect(updates[1].getAttribute('data-garcon-script-update')).toBe('error');
		expect(screen.getAllByText('Child update')).toHaveLength(1);
		expect(screen.getAllByText('Watch update')).toHaveLength(1);
		expect(screen.getByText('Count: 2')).toBeTruthy();
		expect(screen.getByText('Count: 1')).toBeTruthy();
		expect(screen.getByText('TIMEOUT')).toBeTruthy();
		expect(screen.getAllByText('Script failed')).toHaveLength(1);
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-update]')).toBeNull();
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-result]')).toBeNull();
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-updates]')).toBeNull();
		for (const row of container.querySelectorAll('.chat-message')) {
			expect(row.textContent?.trim()).not.toBe('');
		}
	});

	it('keeps unproven script results and updates standalone across paged frozen history', async () => {
		const newest = response([], 1, 3);
		newest.snapshot.frozenMessageCount = 1;
		newest.snapshot.messages = [
			scriptResult({ status: 'ok', returnKind: 'silent', effectCount: 0 }),
			scriptUpdate({ kind: 'child', status: 'ok', count: 1 }),
		];
		newest.page.end = 3;
		const older = response([], 0, 3);
		older.snapshot.frozenMessageCount = 1;
		older.snapshot.messages = [scriptUse()];
		older.page.end = 1;
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(newest).mockResolvedValueOnce(older);

		const { container } = render(SharedChatPageTestHost);

		await waitFor(() =>
			expect(container.querySelector('[data-garcon-script-shared-result]')).toBeTruthy());
		expect(container.querySelectorAll('[data-garcon-script-shared-result]')).toHaveLength(1);
		expect(container.querySelectorAll('[data-garcon-script-update]')).toHaveLength(1);
		expect(container.querySelector('[data-garcon-script-tool]')).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Load earlier messages' }));
		await waitFor(() => expect(container.querySelector('[data-garcon-script-tool]')).toBeTruthy());
		expect(container.querySelectorAll('[data-garcon-script-tool]')).toHaveLength(1);
		expect(container.querySelectorAll('[data-garcon-script-shared-result]')).toHaveLength(1);
		expect(container.querySelectorAll('[data-garcon-script-update]')).toHaveLength(1);
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-result]')).toBeNull();
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-update]')).toBeNull();
		expect(container.querySelector('[data-garcon-script-tool] [data-garcon-script-updates]')).toBeNull();
		expect(screen.getByText('3 of 3 messages')).toBeTruthy();
		for (const row of container.querySelectorAll('.chat-message')) {
			expect(row.textContent?.trim()).not.toBe('');
		}
	});
});

describe('SharedChatPage assistant-progress', () => {
	it('renders the row with Markdown even when Show thinking is off', async () => {
		const settings = createLocalSettingsStore();
		settings.showThinking = false;
		const page = response([], 0, 3);
		page.snapshot.messages = [
			new ThinkingMessage('2025-01-02T03:05:00.000Z', 'Private reasoning'),
			new AssistantProgressMessage('2025-01-02T03:05:01.000Z', '**Shared update** with `bun test`'),
			new AssistantMessage('2025-01-02T03:05:02.000Z', 'Final answer'),
		];
		vi.mocked(sharesApi.getSharedChat).mockResolvedValueOnce(page);
		render(SharedChatPageTestHost, { localSettings: settings });

		const row = (await screen.findByText('Shared update')).closest('.chat-message');
		expect(row).not.toBeNull();
		expect(row?.querySelector('strong')?.textContent).toBe('Shared update');
		expect(row?.querySelector('code')?.textContent).toBe('bun test');
		expect(screen.getByText('Final answer')).toBeTruthy();
		expect(row?.textContent).not.toContain('Private reasoning');
		const thinkingButton = screen.getByRole('button', { name: 'Thinking' });
		expect(thinkingButton.getAttribute('aria-expanded')).toBe('true');

		expect(row?.querySelector('article')).toBeNull();
		expect(row?.querySelector('[data-slot="chat-event-card"]')).toBeNull();
		expect(row?.querySelector('[aria-expanded]')).toBeNull();
		expect(row?.querySelector('[data-async-questions]')).toBeNull();

		settings.showThinking = true;
		await tick();
		expect(screen.getByText('Shared update').closest('.chat-message')).toBe(row);
		expect(row?.querySelector('strong')?.textContent).toBe('Shared update');
	});
});
