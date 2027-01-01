import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { expandPreamble } from '$lib/api/preamble-expansion.js';
import * as m from '$lib/paraglide/messages.js';
import {
	ComposerSnippetController,
	type ComposerSnippetControllerOptions,
} from '$lib/chat/composer/composer-snippet-controller.js';
import { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import { paletteItemForPreamble, type PaletteItem } from '$lib/snippets/selectable-snippet.js';
import { parseSnippetCommand } from '$lib/chat/composer/slash-commands.js';
import type { Preamble } from '$shared/preambles';
import { PREAMBLE_ERROR_CODES } from '$shared/preambles';

vi.mock('$lib/api/preamble-expansion.js', () => ({ expandPreamble: vi.fn() }));
const mockExpandPreamble = vi.mocked(expandPreamble);

const promptPreamble: Preamble = {
	id: '00000000-0000-4000-8000-0000000000a1',
	enabled: false,
	title: 'Review a change',
	snippetShortName: 'review',
	content: 'Review {{arguments}} on {{chat_id}}',
	defaultArguments: 'open PRs',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const plainPrompt: Preamble = {
	...promptPreamble,
	id: '00000000-0000-4000-8000-0000000000a2',
	title: 'Plain rules',
	snippetShortName: 'plain',
	content: 'Follow house rules',
	defaultArguments: undefined,
};

const pathPrompt: Preamble = {
	...promptPreamble,
	id: '00000000-0000-4000-8000-0000000000a3',
	title: 'Path review',
	snippetShortName: 'path_review',
	content: 'Review {{arguments}} in {{project_path}}',
};

const scriptPreamble: Preamble = {
	id: '00000000-0000-4000-8000-0000000000b1',
	enabled: false,
	title: 'Script: garcon-amp',
	snippetShortName: 'amp',
	content: '',
	script: 'preamble(name="Amp")\ndescription="Delegate research"\n',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

function setup(overrides: Partial<ComposerSnippetControllerOptions<string>> = {}) {
	let text = 'Before ;;x after';
	let executionKey = 'local\u0000claude';
	const notifyError = vi.fn();
	const onExpanded = vi.fn();
	const onSettled = vi.fn();
	const beforeExpand = vi.fn();
	const onMissingProjectPath = vi.fn();
	const refreshPreambles = vi.fn(async () => {});
	let catalog = [promptPreamble, plainPrompt, pathPrompt, scriptPreamble];
	const buildServerContext = vi.fn(() => ({
		requestContext: { type: 'chat' as const, chatId: 'chat-1' },
		prepared: '/repo',
	}));
	const controller = new ComposerSnippetController<string>({
		preambles: {
			hasLoaded: true,
			get preambles() {
				return catalog;
			},
			loadInBackground: async () => {},
			refreshIfLoaded: refreshPreambles,
		},
		notifications: { error: notifyError },
		getExecutionKey: () => executionKey,
		isConversationInput: () => true,
		isTransformPending: () => false,
		getText: () => text,
		getSelection: () => ({ start: 7, end: 10 }),
		hasProjectPath: () => true,
		getLocalChatId: () => 'chat-1',
		buildServerContext,
		matchesServerContext: (prepared, response) =>
			prepared === '/repo' &&
			response.contextExecutorId === 'local' &&
			response.contextProjectPath === '/repo',
		beforeExpand,
		onMissingProjectPath,
		onExpanded,
		onSettled,
		...overrides,
	});
	const palette = new SnippetPaletteTriggerState();
	const setTrigger = (trigger: { start: number; end: number; query: string; words?: string } | null) => {
		palette.reset();
		if (trigger) palette.updateDetectedTrigger(trigger, text);
	};
	const setText = (next: string) => {
		text = next;
	};
	const setCatalog = (next: Preamble[]) => {
		catalog = next;
	};
	const scriptsAttach = (add = vi.fn()) => ({
		target: {
			palette,
			attachScript: (script: PaletteItem) => add(script),
		},
		add,
	});
	return {
		controller,
		palette,
		setTrigger,
		setText,
		setCatalog,
		scriptsAttach,
		notifyError,
		onExpanded,
		onSettled,
		beforeExpand,
		onMissingProjectPath,
		refreshPreambles,
		buildServerContext,
		setExecutionKey: (next: string) => {
			executionKey = next;
		},
	};
}

function cmd(input: string) {
	const parsed = parseSnippetCommand(input);
	if (parsed.kind !== 'valid') throw new Error('Expected valid /s command');
	return parsed;
}

beforeEach(() => {
	mockExpandPreamble.mockReset();
});

describe('ComposerSnippetController palette prompt insertion', () => {
	it('inserts a prompt without {{arguments}} locally and replaces the trigger range', async () => {
		const env = setup();
		env.setTrigger({ start: 7, end: 10, query: 'x' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(plainPrompt),
			'',
		);
		expect(result).toBe('inserted');
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Follow house rules after',
			7 + 'Follow house rules'.length,
		);
		expect(mockExpandPreamble).not.toHaveBeenCalled();
	});

	it('passes typed arguments to local prompt expansion', async () => {
		const env = setup();
		env.setTrigger({ start: 7, end: 10, query: 'x' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(promptPreamble),
			'login page',
		);
		expect(result).toBe('inserted');
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Review login page on chat-1 after',
			7 + 'Review login page on chat-1'.length,
		);
	});

	it('appends words after a blank line when prompt has no {{arguments}}', async () => {
		const env = setup();
		env.setTrigger({ start: 7, end: 10, query: 'x' });
		await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(plainPrompt),
			'in src/',
		);
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Follow house rules\n\nin src/ after',
			7 + 'Follow house rules\n\nin src/'.length,
		);
	});

	it('expands a Shell literal palette prompt without conversation input', async () => {
		const env = setup({ isConversationInput: () => false });
		env.setTrigger({ start: 7, end: 10, query: 'x' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(plainPrompt),
			'',
		);
		expect(result).toBe('inserted');
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Follow house rules after',
			7 + 'Follow house rules'.length,
		);
	});

	it('uses expandPreamble fallback for project_path and checks response context', async () => {
		const env = setup();
		mockExpandPreamble.mockResolvedValueOnce({
			success: true,
			sourceId: pathPrompt.id,
			sourceUpdatedAt: pathPrompt.updatedAt,
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'Review API in /repo',
		});
		env.setTrigger({ start: 7, end: 10, query: 'x' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(pathPrompt),
			'API',
		);
		expect(result).toBe('inserted');
		expect(mockExpandPreamble).toHaveBeenCalledWith(
			{
				id: pathPrompt.id,
				arguments: { type: 'value', value: 'API' },
				context: { type: 'chat', chatId: 'chat-1' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Before Review API in /repo after',
			7 + 'Review API in /repo'.length,
		);
	});

	it('rejects a stale prompt before expanding and refreshes the catalog', async () => {
		const env = setup();
		const item = paletteItemForPreamble(plainPrompt);
		env.setCatalog([{ ...plainPrompt, updatedAt: '2026-01-02T00:00:00.000Z' }]);
		const result = await env.controller.insertFromPalette(env.palette, item, '');
		expect(result).toBe('failed');
		expect(env.refreshPreambles).toHaveBeenCalledOnce();
		expect(env.notifyError).toHaveBeenCalledWith(m.prompts_changed_before_insert());
		expect(env.onExpanded).not.toHaveBeenCalled();
	});

	it('shows missing project path when server fallback needs it and path is absent', async () => {
		const env = setup({ hasProjectPath: () => false });
		env.setTrigger(null);
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(pathPrompt),
			'API',
		);
		expect(result).toBe('failed');
		expect(env.onMissingProjectPath).toHaveBeenCalledOnce();
		expect(mockExpandPreamble).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
	});
});

describe('ComposerSnippetController /s invocation', () => {
	it('attaches a script by alias in any case and keeps only trailing words in the draft', async () => {
		const env = setup();
		env.setText('/s AMP check the retry logic');
		const { target, add } = env.scriptsAttach();
		await env.controller.expandInvocation(cmd('/s AMP check the retry logic'), target);
		expect(add).toHaveBeenCalledOnce();
		expect(add.mock.calls[0][0].id).toBe(scriptPreamble.id);
		expect(env.onExpanded).toHaveBeenCalledWith(
			'check the retry logic',
			'check the retry logic'.length,
		);
		expect(mockExpandPreamble).not.toHaveBeenCalled();
	});

	it('clears the /s command from draft when a script has no trailing words', async () => {
		const env = setup();
		env.setText('/s amp');
		const { target, add } = env.scriptsAttach();
		await env.controller.expandInvocation(cmd('/s amp'), target);
		expect(add).toHaveBeenCalledOnce();
		expect(env.onExpanded).toHaveBeenCalledWith('', 0);
	});

	it('opens the insert window with typed search for a script alias when scripts cannot attach here', async () => {
		const env = setup();
		env.setText('/s amp extra words');
		await env.controller.expandInvocation(cmd('/s amp extra words'), {
			palette: env.palette,
		});
		expect(env.palette.isOpen).toBe(true);
		expect(env.palette.initialQuery).toBe('amp');
		expect(env.palette.trigger?.start).toBe(0);
		expect(env.palette.trigger?.end).toBe('/s amp extra words'.length);
		expect(env.palette.trigger?.words).toBe('extra words');
		expect(env.onExpanded).not.toHaveBeenCalled();
	});

	it('expands a prompt alias with trailing words locally into the whole draft', async () => {
		const env = setup();
		env.setText('/s REVIEW login page');
		await env.controller.expandInvocation(cmd('/s REVIEW login page'), {
			palette: env.palette,
		});
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Review login page on chat-1',
			'Review login page on chat-1'.length,
		);
		expect(mockExpandPreamble).not.toHaveBeenCalled();
	});

	it('expands a prompt alias with saved default arguments when no words follow', async () => {
		const env = setup();
		env.setText('/s review');
		await env.controller.expandInvocation(cmd('/s review'), {
			palette: env.palette,
		});
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Review open PRs on chat-1',
			'Review open PRs on chat-1'.length,
		);
	});

	it('appends words after blank line on a prompt alias without {{arguments}}', async () => {
		const env = setup();
		env.setText('/s plain only tests');
		await env.controller.expandInvocation(cmd('/s plain only tests'), {
			palette: env.palette,
		});
		const expected = 'Follow house rules\n\nonly tests';
		expect(env.onExpanded).toHaveBeenCalledWith(expected, expected.length);
	});

	it('opens insert window with search and token range when server reports unknown alias', async () => {
		const env = setup();
		env.setText('/s reviw please check');
		mockExpandPreamble.mockRejectedValueOnce(
			new ApiError(404, 'No prompt or script is called "reviw".', PREAMBLE_ERROR_CODES.notFound),
		);
		await env.controller.expandInvocation(cmd('/s reviw please check'), {
			palette: env.palette,
		});
		expect(mockExpandPreamble).toHaveBeenCalledOnce();
		expect(mockExpandPreamble.mock.calls[0][0].id).toBe('reviw');
		expect(env.palette.isOpen).toBe(true);
		expect(env.palette.initialQuery).toBe('reviw');
		expect(env.palette.trigger?.end).toBe('/s reviw please check'.length);
		expect(env.palette.trigger?.words).toBe('please check');
		expect(env.notifyError).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();

		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(plainPrompt),
			env.palette.trigger?.words ?? '',
		);
		expect(result).toBe('inserted');
		const expected = 'Follow house rules\n\nplease check';
		expect(env.onExpanded).toHaveBeenCalledWith(expected, expected.length);
	});

	it('opens insert window immediately for non-alias tokens and does not call expand', async () => {
		const env = setup();
		env.setText('/s Script: Garcon-Amp');
		await env.controller.expandInvocation(cmd('/s Script: Garcon-Amp'), {
			palette: env.palette,
		});
		expect(env.palette.isOpen).toBe(true);
		expect(env.palette.initialQuery).toBe('Script:');
		expect(mockExpandPreamble).not.toHaveBeenCalled();
	});

	it('notifies on non-404 server failures without opening the window', async () => {
		const env = setup();
		env.setText('/s path_review extra');
		mockExpandPreamble.mockRejectedValueOnce(new Error('connection lost'));
		await env.controller.expandInvocation(cmd('/s path_review extra'), {
			palette: env.palette,
		});
		expect(env.notifyError).toHaveBeenCalledOnce();
		expect(String(env.notifyError.mock.calls[0][0])).toContain('connection lost');
		expect(env.palette.isOpen).toBe(false);
	});

	it('ignores slash invocations for literal Shell input', async () => {
		const env = setup({ isConversationInput: () => false });
		env.setText('/s plain extra');
		await env.controller.expandInvocation(cmd('/s plain extra'), {
			palette: env.palette,
		});
		expect(mockExpandPreamble).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.palette.isOpen).toBe(false);
	});

	it('drops a delayed server response when text or execution target changed', async () => {
		const env = setup();
		env.setText('/s path_review api');
		let release!: (value: Awaited<ReturnType<typeof expandPreamble>>) => void;
		mockExpandPreamble.mockReturnValueOnce(
			new Promise((done) => {
				release = done;
			}),
		);
		const running = env.controller.expandInvocation(cmd('/s path_review api'), {
			palette: env.palette,
		});
		await vi.waitFor(() => expect(mockExpandPreamble).toHaveBeenCalledOnce());
		env.setExecutionKey('other-executor');
		release({
			success: true,
			sourceId: pathPrompt.id,
			sourceUpdatedAt: pathPrompt.updatedAt,
			contextExecutorId: 'local',
			contextProjectPath: '/repo',
			expandedText: 'Review api in /repo',
		});
		await running;
		expect(env.onExpanded).not.toHaveBeenCalled();
	});
});

describe('ComposerSnippetController insert guards', () => {
	it('returns right after lookup when Escape cancelled it even if draft is unchanged', async () => {
		let release!: () => void;
		const gate = new Promise<void>((resolve) => { release = resolve; });
		const loadInBackground = vi.fn(() => gate);
		const basePreambles = [promptPreamble, plainPrompt, pathPrompt, scriptPreamble];
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: basePreambles,
				loadInBackground,
				refreshIfLoaded: vi.fn(async () => {}),
			},
		});
		env.setText('/s review here');
		const running = env.controller.expandInvocation(cmd('/s review here'), { palette: env.palette });
		expect(env.controller.pending).toBe(true);
		env.controller.cancel();
		expect(env.controller.pending).toBe(false);
		release();
		await running;
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(env.palette.isOpen).toBe(false);
		expect(env.notifyError).not.toHaveBeenCalled();
	});

	it('rejects a prompt alias with textErrors before expanding and keeps draft unchanged', async () => {
		const broken = { ...plainPrompt, id: '00000000-0000-4000-8000-0000000000c1', snippetShortName: 'broken', content: '' };
		const notifyError = vi.fn();
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: [broken],
				textErrors: { [broken.id]: 'File not found' },
				loadInBackground: async () => {},
				refreshIfLoaded: vi.fn(async () => {}),
			} as never,
			notifications: { error: notifyError },
		});
		env.setText('/s broken hello');
		await env.controller.expandInvocation(cmd('/s broken hello'), { palette: env.palette });
		expect(notifyError).toHaveBeenCalledWith('File not found');
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(mockExpandPreamble).not.toHaveBeenCalled();
		expect(env.palette.isOpen).toBe(false);
	});

	it('rejects a script alias with scriptErrors without attaching or changing draft', async () => {
		const brokenScript = { ...scriptPreamble, script: '' };
		const notifyError = vi.fn();
		const attachAdd = vi.fn();
		const env = setup({
			preambles: {
				hasLoaded: true,
				preambles: [brokenScript],
				scriptErrors: { [brokenScript.id]: 'Script file unreadable' },
				loadInBackground: async () => {},
				refreshIfLoaded: vi.fn(async () => {}),
			} as never,
			notifications: { error: notifyError },
		});
		env.setText('/s amp keep me');
		const attach = env.scriptsAttach(attachAdd);
		await env.controller.expandInvocation(cmd('/s amp keep me'), attach.target);
		expect(notifyError).toHaveBeenCalledWith('Script file unreadable');
		expect(attachAdd).not.toHaveBeenCalled();
		expect(env.onExpanded).not.toHaveBeenCalled();
		expect(mockExpandPreamble).not.toHaveBeenCalled();
	});

	it('inserts the prefilled words from the field when correcting /s alias to an arguments prompt', async () => {
		const env = setup();
		env.setText('/s reviw login');
		env.setTrigger({ start: 0, end: '/s reviw login'.length, query: 'reviw', words: 'login' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(promptPreamble),
			env.palette.trigger?.words ?? '',
		);
		expect(result).toBe('inserted');
		expect(env.onExpanded).toHaveBeenCalledWith('Review login on chat-1', 'Review login on chat-1'.length);
	});

	it('leaves trailing words in draft when removeTrigger runs for a script from /s recovery', () => {
		const env = setup();
		env.setText('/s reviw login');
		env.setTrigger({ start: 0, end: '/s reviw login'.length, query: 'reviw', words: 'login' });
		expect(env.controller.removeTrigger(env.palette)).toBe(true);
		expect(env.onExpanded).toHaveBeenCalledWith('login', 'login'.length);
	});

	it('leaves the caret where ;; was when removing a script trigger mid-text', () => {
		const env = setup();
		env.setText('Look at ;;the retry');
		env.setTrigger({ start: 8, end: 10, query: '' });
		expect(env.controller.removeTrigger(env.palette)).toBe(true);
		expect(env.onExpanded).toHaveBeenCalledWith('Look at the retry', 8);
	});

	it('inserts exactly the arguments text from the field on unknown-alias recovery', async () => {
		const env = setup();
		env.setText('/s reviw login');
		env.setTrigger({ start: 0, end: '/s reviw login'.length, query: 'reviw', words: 'login' });
		const result = await env.controller.insertFromPalette(
			env.palette,
			paletteItemForPreamble(promptPreamble),
			'user edit in field',
		);
		expect(result).toBe('inserted');
		expect(env.onExpanded).toHaveBeenCalledWith(
			'Review user edit in field on chat-1',
			'Review user edit in field on chat-1'.length,
		);
	});
});
