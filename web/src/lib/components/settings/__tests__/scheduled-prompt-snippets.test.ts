import { describe, expect, it, vi, beforeEach } from 'vitest';
import { ScheduledPromptSnippets } from '../scheduled-prompt-snippets.svelte';
import { expandPreamble } from '$lib/api/preamble-expansion.js';
import { paletteItemForPreamble, type PaletteItem } from '$lib/snippets/selectable-snippet.js';
import type { Preamble } from '$shared/preambles';

vi.mock('$lib/api/preamble-expansion.js', () => ({ expandPreamble: vi.fn() }));
const expand = vi.mocked(expandPreamble);

const pathPrompt: Preamble = {
	id: '00000000-0000-4000-8000-0000000000c1',
	enabled: false,
	title: 'Path review',
	snippetShortName: 'path_review',
	content: 'Review {{arguments}} in {{project_path}} {{chat_id}}',
	defaultArguments: 'API',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const localPrompt: Preamble = {
	...pathPrompt,
	id: '00000000-0000-4000-8000-0000000000c2',
	title: 'Local review',
	snippetShortName: 'local_review',
	content: 'Review {{arguments}} on {{current_date}} for {{chat_id}}',
};

const plainPrompt: Preamble = {
	...pathPrompt,
	id: '00000000-0000-4000-8000-0000000000c3',
	title: 'Plain checklist',
	snippetShortName: 'checklist',
	content: 'Checklist step one',
	defaultArguments: undefined,
};

const localItem = paletteItemForPreamble(localPrompt);
const serverItem = paletteItemForPreamble(pathPrompt);
const plainItem = paletteItemForPreamble(plainPrompt);

const response = {
	success: true as const,
	sourceId: pathPrompt.id,
	sourceUpdatedAt: pathPrompt.updatedAt,
	contextProjectPath: '/repo',
	contextExecutorId: 'local',
	expandedText: 'Review API in /repo {{chat_id}}',
};

function fixture(
	options: {
		preambles?: Preamble[];
		hasLoaded?: boolean;
		context?: boolean;
	} = {},
) {
	const input = { prompt: 'Before selected after', key: 'new-chat:/repo' };
	const catalog = { preambles: options.preambles ?? [pathPrompt, localPrompt, plainPrompt] };
	const onInsert = vi.fn((_text: string, _range: { from: number; to: number }) => true);
	const onPendingChange = vi.fn();
	const refreshPreambles = vi.fn(async () => {});
	const controller = new ScheduledPromptSnippets({
		preambles: {
			get hasLoaded() {
				return options.hasLoaded ?? true;
			},
			get preambles() {
				return catalog.preambles;
			},
			refreshIfLoaded: refreshPreambles,
		},
		get prompt() {
			return input.prompt;
		},
		get interactionKey() {
			return input.key;
		},
		get context() {
			return options.context === false
				? null
				: {
						type: 'scheduled-prompt' as const,
						target: { type: 'new-chat' as const, projectPath: '/repo' },
					};
		},
		onInsert,
		onPendingChange,
	});
	return { input, catalog, controller, onInsert, onPendingChange, refreshPreambles };
}

beforeEach(() => {
	expand.mockReset();
	expand.mockResolvedValue(response);
});

describe('scheduled prompt insert window controller', () => {
	it('expands prompts locally in scheduled mode keeping chat_id and dates literal', async () => {
		const { controller, onInsert, onPendingChange } = fixture();
		controller.open(7, 15);
		expect(await controller.insert(localItem, 'API')).toBe('inserted');
		expect(onInsert).toHaveBeenCalledWith('Review API on {{current_date}} for {{chat_id}}', {
			from: 7,
			to: 15,
		});
		expect(await controller.insert(plainItem, '')).toBe('inserted');
		expect(onInsert).toHaveBeenLastCalledWith('Checklist step one', { from: 7, to: 15 });
		expect(expand).not.toHaveBeenCalled();
		expect(onPendingChange).not.toHaveBeenCalled();
	});

	it('appends words after blank line for scheduled prompt without {{arguments}}', async () => {
		const { controller, onInsert } = fixture();
		controller.open(0, 6);
		expect(await controller.insert(plainItem, 'extra detail')).toBe('inserted');
		expect(onInsert).toHaveBeenCalledWith('Checklist step one\n\nextra detail', { from: 0, to: 6 });
	});

	it('refuses script items in scheduled insert', async () => {
		const scriptItem: PaletteItem = paletteItemForPreamble({
			...pathPrompt,
			script: 'preamble()',
			content: '',
		});
		const { controller, onInsert } = fixture();
		expect(await controller.insert(scriptItem, '')).toBe('failed');
		expect(onInsert).not.toHaveBeenCalled();
	});

	it('refuses an expansion when the editor detached', async () => {
		const { controller, onInsert } = fixture();
		controller.open(7, 15);
		onInsert.mockReturnValue(false);
		expect(await controller.insert(localItem, 'API')).toBe('failed');
	});

	it('surfaces local scheduled boundary errors without calling expandPreamble', async () => {
		const boundary = paletteItemForPreamble({
			...localPrompt,
			content: 'Run {{arguments}}{{chat_id}}',
		});
		const { controller, onInsert, onPendingChange } = fixture();
		controller.open(7, 15);
		expect(await controller.insert(boundary, 'x\\')).toBe('failed');
		expect(controller.error).toBeTruthy();
		expect(expand).not.toHaveBeenCalled();
		expect(onPendingChange).not.toHaveBeenCalled();
		expect(onInsert).not.toHaveBeenCalled();
	});

	it('supplies the replacement range and expandPreamble request during server expansion', async () => {
		const { controller, onInsert, onPendingChange } = fixture();
		controller.open(7, 15);
		expect(await controller.insert(serverItem, 'API')).toBe('inserted');
		expect(expand.mock.calls[0][0]).toEqual({
			id: pathPrompt.id,
			arguments: { type: 'value', value: 'API' },
			context: { type: 'scheduled-prompt', target: { type: 'new-chat', projectPath: '/repo' } },
		});
		expect(onInsert).toHaveBeenCalledWith('Review API in /repo {{chat_id}}', { from: 7, to: 15 });
		expect(onPendingChange.mock.calls).toEqual([[true], [false]]);
	});

	it('replaces the configured inline trigger while preserving surrounding prose', async () => {
		const { input, controller, onInsert } = fixture();
		input.prompt = 'Before ;;review after';
		controller.detectTrigger(15, ';;');
		expect(controller.palette.isOpen).toBe(true);
		expect(controller.palette.initialQuery).toBe('review');
		expect(await controller.insert(serverItem, '')).toBe('inserted');
		expect(onInsert).toHaveBeenCalledWith('Review API in /repo {{chat_id}}', { from: 7, to: 15 });
	});

	it('discards delayed responses after edit, target change or close', async () => {
		for (const change of ['edit', 'target', 'close']) {
			const { input, controller, onInsert } = fixture();
			let resolve!: (value: typeof response) => void;
			expand.mockImplementationOnce(() => new Promise((done) => (resolve = done)));
			controller.open(7, 15);
			const pending = controller.insert(serverItem, 'API');
			if (change === 'edit') input.prompt = 'Edited';
			if (change === 'target') input.key = 'chat:other';
			if (change === 'close') controller.cancel();
			resolve(response);
			expect(await pending).toBe(change === 'close' ? 'cancelled' : 'failed');
			expect(onInsert).not.toHaveBeenCalled();
		}
	});

	it('keeps text intact and exposes expansion failure message', async () => {
		const { controller, onInsert } = fixture();
		expand.mockRejectedValueOnce(new Error('Path unavailable'));
		expect(await controller.insert(serverItem, '')).toBe('failed');
		expect(controller.error).toBe('Path unavailable');
		expect(onInsert).not.toHaveBeenCalled();
	});

	it('rejects stale catalog or source mismatches and refreshes preambles', async () => {
		const mismatch = fixture();
		expand.mockResolvedValueOnce({ ...response, sourceUpdatedAt: '2026-01-02T00:00:00.000Z' });
		mismatch.controller.open(7, 15);
		expect(await mismatch.controller.insert(serverItem, '')).toBe('failed');
		expect(mismatch.controller.error).toContain('changed');
		expect(mismatch.refreshPreambles).toHaveBeenCalledOnce();
		expect(mismatch.onInsert).not.toHaveBeenCalled();
		expand.mockClear();

		const updatedCatalog = fixture();
		updatedCatalog.controller.open(7, 15);
		updatedCatalog.catalog.preambles = [{ ...pathPrompt, updatedAt: '2026-01-03T00:00:00.000Z' }];
		expect(await updatedCatalog.controller.insert(serverItem, '')).toBe('failed');
		expect(updatedCatalog.controller.error).toContain('changed');
		expect(expand).not.toHaveBeenCalled();
	});

	it('fails when catalog is not loaded yet', async () => {
		const { controller, onInsert } = fixture({ hasLoaded: false });
		controller.open(7, 15);
		expect(await controller.insert(localItem, 'API')).toBe('failed');
		expect(controller.error).toContain('changed');
		expect(onInsert).not.toHaveBeenCalled();
	});

	it('refuses a server fallback when the response context mismatches', async () => {
		for (const mismatch of [{ contextProjectPath: '/other' }, { contextExecutorId: 'remote-1' }]) {
			const { controller, onInsert } = fixture();
			expand.mockResolvedValueOnce({ ...response, ...mismatch });
			controller.open(7, 15);
			expect(await controller.insert(serverItem, 'API')).toBe('failed');
			expect(onInsert).not.toHaveBeenCalled();
		}
	});
});
