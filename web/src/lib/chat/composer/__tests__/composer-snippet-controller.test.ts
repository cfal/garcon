import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { expandSnippet } from '$lib/api/snippets.js';
import {
	ComposerSnippetController,
	type ComposerSnippetControllerOptions,
	type ScriptCommandContext,
} from '$lib/chat/composer/composer-snippet-controller.js';
import type { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import {
	preambleToSelectable,
	snippetToSelectable,
	type SelectableScript,
} from '$lib/snippets/selectable-snippet.js';
import type { Preamble } from '$shared/preambles';
import { SNIPPET_ERROR_CODES, type ExpandSnippetResponse, type Snippet } from '$shared/snippets';

vi.mock('$lib/api/snippets.js', () => ({ expandSnippet: vi.fn() }));
const mockExpandSnippet = vi.mocked(expandSnippet);

const snippet: Snippet = {
	id: 'snippet-1',
	shortName: 'review',
	template: 'Review {{arguments}} for {{chat_id}}',
	defaultArguments: 'open PRs',
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const pathSnippet: Snippet = {
	...snippet,
	id: 'snippet-path',
	shortName: 'path_review',
	template: 'Review {{arguments}} in {{project_path}}',
};

const pathSnippetResponse: ExpandSnippetResponse = {
	success: true,
	source: 'snippet',
	sourceId: pathSnippet.id,
	sourceUpdatedAt: pathSnippet.updatedAt,
	shortName: pathSnippet.shortName,
	contextExecutorId: 'local',
	contextProjectPath: '/repo',
	expandedText: 'Review docs in /repo',
};

const preamble: Preamble = {
	id: '00000000-0000-4000-8000-000000000001',
	enabled: false,
	title: 'Manual context',
	snippetShortName: 'ctx',
	content: 'Context {{chat_id}}',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

function setup(overrides: Partial<ComposerSnippetControllerOptions<string>> = {}) {
	let text = 'Before ;;review after';
	let executionKey = 'local\u0000claude';
	const notifyError = vi.fn();
	const onExpanded = vi.fn();
	const onSettled = vi.fn();
	const beforeExpand = vi.fn();
	const refreshSnippets = vi.fn(async () => {});
	const refreshPreambles = vi.fn(async () => {});
	const buildServerContext = vi.fn(() => ({
		requestContext: { type: 'chat' as const, chatId: 'chat-1' },
		prepared: '/repo',
	}));
	const controller = new ComposerSnippetController<string>({
		snippets: {
			hasLoaded: true,
			snippets: [snippet, pathSnippet],
			loadInBackground: async () => {},
			refreshIfLoaded: refreshSnippets,
		},
		preambles: {
			hasLoaded: true,
			preambles: [preamble],
			loadInBackground: async () => {},
			refreshIfLoaded: refreshPreambles,
		},
		notifications: { error: notifyError },
		getExecutionKey: () => executionKey,
		isConversationInput: () => true,
		isTransformPending: () => false,
		getText: () => text,
		getSelection: () => ({ start: 0, end: 0 }),
		hasProjectPath: () => true,
		getLocalChatId: () => 'chat-1',
		buildServerContext,
		matchesServerContext: (prepared, response) =>
			prepared === '/repo' &&
			response.contextExecutorId === 'local' &&
			response.contextProjectPath === '/repo',
		beforeExpand,
		onExpanded,
		onSettled,
		...overrides,
	});
	const palette: Pick<SnippetPaletteTriggerState, 'trigger' | 'complete' | 'dismiss'> = {
		trigger: { start: 7, end: 15, query: 'review' },
		complete: vi.fn(),
		dismiss: vi.fn(),
	};
	return {
		controller,
		palette,
		notifyError,
		onExpanded,
		onSettled,
		beforeExpand,
		refreshSnippets,
		refreshPreambles,
		buildServerContext,
		setText: (next: string) => {
			text = next;
		},
		setExecutionKey: (next: string) => {
			executionKey = next;
		},
	};
}

beforeEach(() => {
	mockExpandSnippet.mockReset();
});

describe('ComposerSnippetController', () => {
	it('expands eligible palette snippets locally without calling expandSnippet', async () => {
		const env = setup();
		const result = await env.controller.insertFromPalette(
			env.palette,
			snippetToSelectable(snippet),
			'API',
		);

		expect(result).toBe('inserted');
		expect(mockExpandSnippet).not.toHaveBeenCalled();
		expect(env.buildServerContext).not.toHaveBeenCalled();
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Review API for chat-1 after',
			'Before Review API for chat-1'.length,
		);
		expect(env.palette.complete).toHaveBeenCalledTimes(1);
		expect(env.palette.dismiss).not.toHaveBeenCalled();
	});

	it.each(['review.name', 'bad!name'])('refuses the invalid short name %s', async (shortName) => {
		const env = setup();
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName,
			arguments: { type: 'default' },
		});
		expect(env.notifyError).toHaveBeenCalledOnce();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(mockExpandSnippet).not.toHaveBeenCalled();
	});

	it('expands loaded slash invocations locally and preserves omitted vs empty arguments', async () => {
		const env = setup();
		env.setText('/s review');
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: 'review',
			arguments: { type: 'default' },
		});
		expect(env.onExpanded).toHaveBeenLastCalledWith(
			'Review open PRs for chat-1',
			'Review open PRs for chat-1'.length,
		);

		env.setText('/s review ');
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: 'review',
			arguments: { type: 'value', value: '' },
		});
		expect(env.onExpanded).toHaveBeenLastCalledWith(
			'Review  for chat-1',
			'Review  for chat-1'.length,
		);

		env.setText('/s ctx');
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: 'ctx',
			arguments: { type: 'default' },
		});
		expect(env.onExpanded).toHaveBeenLastCalledWith('Context chat-1', 'Context chat-1'.length);
		expect(mockExpandSnippet).not.toHaveBeenCalled();
	});

	it('falls back to server expansion for project_path snippets and unknown slash names', async () => {
		const env = setup();
		mockExpandSnippet.mockResolvedValueOnce(pathSnippetResponse);

		const paletteResult = await env.controller.insertFromPalette(
			env.palette,
			snippetToSelectable(pathSnippet),
			'docs',
		);
		expect(paletteResult).toBe('inserted');
		expect(mockExpandSnippet).toHaveBeenCalledTimes(1);
		expect(env.onExpanded).toHaveBeenLastCalledWith(
			'Before Review docs in /repo after',
			'Before Review docs in /repo'.length,
		);

		env.setText('/s unknown_on_client');
		mockExpandSnippet.mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'server-only',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'unknown_on_client',
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'Expanded from server',
		});
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: 'unknown_on_client',
			arguments: { type: 'default' },
		});
		expect(mockExpandSnippet).toHaveBeenCalledTimes(2);
		expect(env.onExpanded).toHaveBeenLastCalledWith(
			'Expanded from server',
			'Expanded from server'.length,
		);
	});

	it('refreshes both affected catalogs when a palette server fallback returns another source', async () => {
		const datePreamble = { ...preamble, content: 'Today {{current_date}}' };
		const refreshPreambles = vi.fn(async () => {});
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: [datePreamble],
				loadInBackground: async () => {},
				refreshIfLoaded: refreshPreambles,
			},
		});
		const selectablePreamble = preambleToSelectable(datePreamble)!;
		mockExpandSnippet.mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'moved-to-snippet',
			sourceUpdatedAt: '2026-01-02T00:00:00.000Z',
			shortName: selectablePreamble.shortName,
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'should not apply',
		});

		const result = await env.controller.insertFromPalette(env.palette, selectablePreamble, '');
		expect(result).toBe('cancelled');
		expect(refreshPreambles).toHaveBeenCalledTimes(1);
		expect(env.refreshSnippets).toHaveBeenCalledTimes(1);
		expect(env.notifyError).toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.palette.dismiss).toHaveBeenCalledTimes(1);
	});

	it('keeps arguments dialog open on local validation failure and refreshes on 404', async () => {
		const env = setup();
		const failResult = await env.controller.insertFromPalette(
			env.palette,
			snippetToSelectable(snippet),
			'x'.repeat(32_001),
		);
		expect(failResult).toBe('failed');
		expect(env.palette.dismiss).not.toHaveBeenCalled();
		expect(env.palette.complete).not.toHaveBeenCalled();
		expect(env.notifyError).toHaveBeenCalledTimes(1);

		mockExpandSnippet.mockRejectedValueOnce(new ApiError(404, 'Not found'));
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: 'missing',
			arguments: { type: 'default' },
		});
		expect(env.refreshSnippets).toHaveBeenCalledTimes(1);
		expect(env.refreshPreambles).toHaveBeenCalledTimes(1);
	});

	it.each(['text', 'executionKey'] as const)(
		'discards stale server fallback results when %s changes in flight',
		async (change) => {
			const env = setup();
			let resolve!: (value: ExpandSnippetResponse) => void;
			mockExpandSnippet.mockReturnValueOnce(new Promise((done) => (resolve = done)));

			const running = env.controller.insertFromPalette(
				env.palette,
				snippetToSelectable(pathSnippet),
				'docs',
			);
			if (change === 'text') env.setText('Edited in flight');
			else env.setExecutionKey('remote\u0000codex');
			resolve({ ...pathSnippetResponse, expandedText: 'stale expansion' });

			expect(await running).toBe('cancelled');
			expect(env.onExpanded).not.toHaveBeenCalled();
		},
	);

	it('cancels a server fallback palette insertion if the loaded catalog changes or deletes the snippet in flight', async () => {
		for (const mutation of ['updated', 'deleted'] as const) {
			let loadedSnippets: Snippet[] = [snippet, pathSnippet];
			const env = setup({
				snippets: {
					hasLoaded: true,
					get snippets() {
						return loadedSnippets;
					},
					loadInBackground: async () => {},
					refreshIfLoaded: vi.fn(async () => {}),
				},
			});
			let resolve!: (value: ExpandSnippetResponse) => void;
			mockExpandSnippet.mockReturnValueOnce(new Promise((done) => (resolve = done)));

			const running = env.controller.insertFromPalette(
				env.palette,
				snippetToSelectable(pathSnippet),
				'docs',
			);
			loadedSnippets =
				mutation === 'updated'
					? [snippet, { ...pathSnippet, updatedAt: '2026-01-03T00:00:00.000Z' }]
					: [snippet];
			resolve({ ...pathSnippetResponse, expandedText: 'stale expansion' });

			expect(await running).toBe('cancelled');
			expect(env.onExpanded).not.toHaveBeenCalled();
			expect(env.notifyError).toHaveBeenCalledWith('That snippet changed. Select it again.');
			expect(env.palette.dismiss).toHaveBeenCalledTimes(1);
		}
	});

	it('handles missing project path with optional callback', async () => {
		const onMissingProjectPath = vi.fn();
		const env = setup({ hasProjectPath: () => false, onMissingProjectPath });

		expect(
			await env.controller.insertFromPalette(
				env.palette,
				snippetToSelectable(snippet),
				'API',
			),
		).toBe('cancelled');
		expect(onMissingProjectPath).toHaveBeenCalledTimes(1);
		expect(env.onSettled).toHaveBeenCalledTimes(1);
		expect(mockExpandSnippet).not.toHaveBeenCalled();
	});

	it('dismisses the palette when insertion cancels early before execution', async () => {
		const pendingEnv = setup({ isTransformPending: () => true });
		expect(
			await pendingEnv.controller.insertFromPalette(
				pendingEnv.palette,
				snippetToSelectable(snippet),
				'API',
			),
		).toBe('cancelled');
		expect(pendingEnv.palette.dismiss).toHaveBeenCalledTimes(1);
		expect(pendingEnv.palette.complete).not.toHaveBeenCalled();
		expect(pendingEnv.beforeExpand).not.toHaveBeenCalled();
		expect(pendingEnv.onExpanded).not.toHaveBeenCalled();

		const detachedEnv = setup({ getSelection: () => null });
		expect(
			await detachedEnv.controller.insertFromPalette(
				detachedEnv.palette,
				snippetToSelectable(snippet),
				'API',
			),
		).toBe('cancelled');
		expect(detachedEnv.palette.dismiss).toHaveBeenCalledTimes(1);
		expect(detachedEnv.beforeExpand).not.toHaveBeenCalled();
	});

	it('cancels palette insertion without expanding when the loaded catalog changed or removed the item', async () => {
		let loadedSnippets: Snippet[] = [snippet];
		const env = setup({
			snippets: {
				hasLoaded: true,
				get snippets() {
					return loadedSnippets;
				},
				loadInBackground: async () => {},
				refreshIfLoaded: vi.fn(async () => {}),
			},
		});
		const selected = snippetToSelectable(snippet);
		loadedSnippets = [{ ...snippet, template: 'Changed {{arguments}}', updatedAt: '2026-01-02T00:00:00.000Z' }];

		expect(await env.controller.insertFromPalette(env.palette, selected, 'API')).toBe('cancelled');
		expect(mockExpandSnippet).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.notifyError).toHaveBeenCalledWith('That snippet changed. Select it again.');
		expect(env.palette.dismiss).toHaveBeenCalledTimes(1);

		loadedSnippets = [];
		expect(await env.controller.insertFromPalette(env.palette, selected, 'API')).toBe('cancelled');
		expect(mockExpandSnippet).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
	});

	it('cancels held palette insertion without expanding when the owning catalog becomes invalidated', async () => {
		let snippetsLoaded = true;
		const env = setup({
			snippets: {
				get hasLoaded() {
					return snippetsLoaded;
				},
				get snippets() {
					return snippetsLoaded ? [snippet] : [];
				},
				loadInBackground: async () => {},
				refreshIfLoaded: vi.fn(async () => {}),
			},
		});
		const selected = snippetToSelectable(snippet);
		snippetsLoaded = false;

		expect(await env.controller.insertFromPalette(env.palette, selected, 'API')).toBe('cancelled');
		expect(mockExpandSnippet).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.notifyError).toHaveBeenCalledWith('That snippet changed. Select it again.');
		expect(env.palette.dismiss).toHaveBeenCalledTimes(1);
	});

	it('falls back to server and refreshes both catalogs when a short name appears in both client caches', async () => {
		const duplicatePreamble: Preamble = {
			...preamble,
			id: '00000000-0000-4000-8000-000000000099',
			snippetShortName: snippet.shortName,
			content: 'Reassigned {{chat_id}}',
		};
		const preamblesRefresh = vi.fn(async () => {});
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: [preamble, duplicatePreamble],
				loadInBackground: async () => {},
				refreshIfLoaded: preamblesRefresh,
			},
		});

		env.setText(`/s ${snippet.shortName}`);
		mockExpandSnippet.mockResolvedValueOnce({
			success: true,
			source: 'preamble',
			sourceId: duplicatePreamble.id,
			sourceUpdatedAt: duplicatePreamble.updatedAt,
			shortName: snippet.shortName,
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'Reassigned chat-1',
		});
		await env.controller.expandInvocation({
			kind: 'valid',
			shortName: snippet.shortName,
			arguments: { type: 'default' },
		});
		expect(mockExpandSnippet).toHaveBeenCalledTimes(1);
		expect(env.refreshSnippets).toHaveBeenCalledTimes(1);
		expect(preamblesRefresh).toHaveBeenCalledTimes(1);
		expect(env.onExpanded).toHaveBeenLastCalledWith('Reassigned chat-1', 'Reassigned chat-1'.length);

		for (const selected of [
			snippetToSelectable(snippet),
			preambleToSelectable(duplicatePreamble)!,
		]) {
			const callsBefore = mockExpandSnippet.mock.calls.length;
			const snippetRefreshesBefore = env.refreshSnippets.mock.calls.length;
			const preambleRefreshesBefore = preamblesRefresh.mock.calls.length;
			expect(await env.controller.insertFromPalette(env.palette, selected, '')).toBe('cancelled');
			expect(mockExpandSnippet).toHaveBeenCalledTimes(callsBefore);
			expect(env.refreshSnippets).toHaveBeenCalledTimes(snippetRefreshesBefore + 1);
			expect(preamblesRefresh).toHaveBeenCalledTimes(preambleRefreshesBefore + 1);
		}
	});

	it('reconciles both catalogs before same-source mismatch if an ambiguous preamble arrives in flight', async () => {
		let loadedPreambles: Preamble[] = [preamble];
		const preamblesRefresh = vi.fn(async () => {});
		const env = setup({
			preambles: {
				hasLoaded: true,
				get preambles() {
					return loadedPreambles;
				},
				loadInBackground: async () => {},
				refreshIfLoaded: preamblesRefresh,
			},
		});
		let resolve!: (value: ExpandSnippetResponse) => void;
		mockExpandSnippet.mockReturnValueOnce(new Promise((done) => (resolve = done)));

		const pending = env.controller.insertFromPalette(
			env.palette,
			snippetToSelectable(pathSnippet),
			'docs',
		);
		loadedPreambles = [
			preamble,
			{
				...preamble,
				id: '00000000-0000-4000-8000-000000000088',
				snippetShortName: pathSnippet.shortName,
			},
		];
		resolve({
			success: true,
			source: 'snippet',
			sourceId: pathSnippet.id,
			sourceUpdatedAt: '2026-01-02T00:00:00.000Z',
			shortName: pathSnippet.shortName,
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'newer same source',
		});

		expect(await pending).toBe('cancelled');
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.refreshSnippets).toHaveBeenCalledTimes(1);
		expect(preamblesRefresh).toHaveBeenCalledTimes(1);
	});

	it('starts server fallback synchronously so same-turn cancel prevents insertion', async () => {
		const env = setup();
		const palettePending = Promise.withResolvers<ExpandSnippetResponse>();
		mockExpandSnippet.mockReturnValueOnce(palettePending.promise);

		const runningPalette = env.controller.insertFromPalette(
			env.palette,
			snippetToSelectable(pathSnippet),
			'docs',
		);
		expect(env.controller.pending).toBe(true);
		env.controller.cancel();
		expect(env.controller.pending).toBe(false);
		palettePending.resolve(pathSnippetResponse);

		expect(await runningPalette).toBe('cancelled');
		expect(env.onExpanded).not.toHaveBeenCalled();

		env.setText('/s path_review');
		const slashPending = Promise.withResolvers<ExpandSnippetResponse>();
		mockExpandSnippet.mockReturnValueOnce(slashPending.promise);
		const runningSlash = env.controller.expandInvocation({
			kind: 'valid',
			shortName: pathSnippet.shortName,
			arguments: { type: 'default' },
		});
		expect(env.controller.pending).toBe(true);
		env.controller.cancel();
		expect(env.controller.pending).toBe(false);
		slashPending.resolve(pathSnippetResponse);

		await runningSlash;
		expect(env.onExpanded).not.toHaveBeenCalled();
	});

	it('lowercases /s once so REVIEW expands the snippet review', async () => {
		const env = setup();
		env.setText('/s REVIEW');
		await env.controller.expandInvocation({ kind: 'valid', shortName: 'REVIEW', arguments: { type: 'default' } });
		expect(env.onExpanded).toHaveBeenCalledWith('Review open PRs for chat-1', 'Review open PRs for chat-1'.length);
		expect(mockExpandSnippet).not.toHaveBeenCalled();
	});

	const scriptCtx = (
		palette: unknown,
		add: (script: SelectableScript) => void,
		availableScripts: SelectableScript[] = [],
	): ScriptCommandContext => ({
		palette: palette as ScriptCommandContext['palette'],
		scripts: () => availableScripts,
		add,
	});
	const mockPalette = () => ({ reset: vi.fn(), updateDetectedTrigger: vi.fn(), complete: vi.fn(), dismiss: vi.fn() });

	it('asks the server for a valid short name even when an old snippet list is loaded', async () => {
		const env = setup();
		mockExpandSnippet.mockResolvedValueOnce({
			...pathSnippetResponse,
			shortName: 'fresh_name',
			expandedText: 'From server',
		});
		env.setText('/s FRESH_NAME');
		const palette = mockPalette();
		await env.controller.expandInvocation(
			{ kind: 'valid', shortName: 'FRESH_NAME', arguments: { type: 'default' } },
			scriptCtx(palette, vi.fn()),
		);
		expect(mockExpandSnippet).toHaveBeenCalledTimes(1);
		expect(env.onExpanded).toHaveBeenCalledWith('From server', 'From server'.length);
		expect(palette.updateDetectedTrigger).not.toHaveBeenCalled();
	});

	it.each([
		['is not available here', []],
		['lost it while the chat was being prepared', [{ source: 'script', key: `script:${preamble.id}`, id: preamble.id, shortName: 'Script: garcon-amp', title: 'Script: garcon-amp', body: '' }]],
	] satisfies [string, SelectableScript[]][])('opens picker with search when the script with the short name %s', async (_case, available) => {
		const namedScript: Preamble = {
			...preamble,
			title: 'Script: garcon-amp',
			script: 'preamble(name="Amp")',
			content: '',
			snippetShortName: 'amp',
		};
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: [namedScript],
				loadInBackground: async () => {},
				refreshIfLoaded: vi.fn(async () => {}),
			},
		});
		env.setText('/s amp');
		const palette = mockPalette();
		const add = vi.fn();
		await env.controller.expandInvocation(
			{ kind: 'valid', shortName: 'amp', arguments: { type: 'default' } },
			scriptCtx(palette, add, available),
		);
		expect(add).not.toHaveBeenCalled();
		expect(mockExpandSnippet).not.toHaveBeenCalled();
		expect(palette.updateDetectedTrigger).toHaveBeenCalledWith(expect.objectContaining({ query: 'amp' }), '/s amp');
	});

	it('opens picker only for SNIPPET_NOT_FOUND and shows other 404 errors as errors', async () => {
		const envMissingChat = setup();
		mockExpandSnippet.mockRejectedValueOnce(new ApiError(404, 'Missing chat', SNIPPET_ERROR_CODES.chatNotFound));
		envMissingChat.setText('/s missing_chat_name');
		const palette1 = mockPalette();
		await envMissingChat.controller.expandInvocation(
			{ kind: 'valid', shortName: 'missing_chat_name', arguments: { type: 'default' } },
			scriptCtx(palette1, vi.fn()),
		);
		expect(envMissingChat.notifyError).toHaveBeenCalledOnce();
		expect(palette1.updateDetectedTrigger).not.toHaveBeenCalled();

		const envPlain404 = setup();
		mockExpandSnippet.mockRejectedValueOnce(new ApiError(404, 'Plain 404'));
		envPlain404.setText('/s plain_missing');
		const palettePlain = mockPalette();
		await envPlain404.controller.expandInvocation(
			{ kind: 'valid', shortName: 'plain_missing', arguments: { type: 'default' } },
			scriptCtx(palettePlain, vi.fn()),
		);
		expect(envPlain404.notifyError).toHaveBeenCalledOnce();
		expect(palettePlain.updateDetectedTrigger).not.toHaveBeenCalled();

		const envNotFound = setup();
		mockExpandSnippet.mockRejectedValueOnce(new ApiError(404, 'Not found', SNIPPET_ERROR_CODES.notFound));
		envNotFound.setText('/s MISSING_NAME');
		const palette2 = mockPalette();
		await envNotFound.controller.expandInvocation(
			{ kind: 'valid', shortName: 'MISSING_NAME', arguments: { type: 'default' } },
			scriptCtx(palette2, vi.fn()),
		);
		expect(envNotFound.notifyError).not.toHaveBeenCalled();
		expect(palette2.updateDetectedTrigger).toHaveBeenCalledWith(
			expect.objectContaining({ query: 'missing_name' }),
			'/s MISSING_NAME',
		);
	});

	it('does not add a script when snippet and script share a name in client lists and refreshes both', async () => {
		const scriptAmp: Preamble = {
			...preamble,
			title: 'Script: garcon-amp',
			script: 'preamble(name="Amp")',
			content: '',
			snippetShortName: 'amp',
		};
		const refreshPreambles = vi.fn(async () => {});
		const refreshSnippets = vi.fn(async () => {});
		const env = setup({
			snippets: {
				hasLoaded: true,
				snippets: [{ ...snippet, shortName: 'amp' }],
				loadInBackground: async () => {},
				refreshIfLoaded: refreshSnippets,
			},
			preambles: {
				hasLoaded: true,
				preambles: [scriptAmp],
				loadInBackground: async () => {},
				refreshIfLoaded: refreshPreambles,
			},
		});
		env.setText('/s amp');
		const palette = mockPalette();
		const add = vi.fn();
		const selectableScript: SelectableScript = { source: 'script', key: `script:${scriptAmp.id}`, id: scriptAmp.id, shortName: 'amp', title: scriptAmp.title, body: '' };
		await env.controller.expandInvocation(
			{ kind: 'valid', shortName: 'amp', arguments: { type: 'default' } },
			scriptCtx(palette, add, [selectableScript]),
		);
		expect(add).not.toHaveBeenCalled();
		expect(refreshSnippets).toHaveBeenCalledTimes(1);
		expect(refreshPreambles).toHaveBeenCalledTimes(1);
	});

});
