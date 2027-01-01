import { describe, expect, it } from 'vitest';
import type { Preamble } from '$shared/preambles';
import {
	isPromptSelectionStale,
	tryExpandSelectablePromptLocally,
	type PreambleCatalogLookup,
} from '../local-snippet-expansion';
import { paletteItemForPreamble } from '../selectable-snippet';

const base: Preamble = {
	id: '00000000-0000-4000-8000-000000000001',
	enabled: false,
	title: 'Review a change',
	snippetShortName: 'review',
	content: 'Review {{arguments}} in {{project_path}}',
	defaultArguments: 'open PRs',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const immediate = (chatId = 'chat-1') => ({
	kind: 'immediate' as const,
	getChatId: () => chatId,
});

describe('local prompt expansion', () => {
	it('keeps template variables in appended words literal in a schedule', () => {
		const item = paletteItemForPreamble({ ...base, content: 'Review' });
		expect(
			tryExpandSelectablePromptLocally(
				item,
				{ type: 'value', value: '{{chat_id}}' },
				{ kind: 'scheduled' },
			),
		).toEqual({ kind: 'expanded', expandedText: 'Review\n\n\\{{chat_id}}' });
	});

	it('expands {{arguments}} from default or typed value and replaces active chat_id', () => {
		const item = paletteItemForPreamble({
			...base,
			content: 'Review {{arguments}} on {{chat_id}}',
		});
		const def = tryExpandSelectablePromptLocally(item, { type: 'default' }, immediate());
		expect(def).toEqual({ kind: 'expanded', expandedText: 'Review open PRs on chat-1' });

		const val = tryExpandSelectablePromptLocally(
			item,
			{ type: 'value', value: 'the login page' },
			immediate(),
		);
		expect(val).toEqual({
			kind: 'expanded',
			expandedText: 'Review the login page on chat-1',
		});
	});

	it('appends typed words after a blank line when the text has no active {{arguments}}', () => {
		const item = paletteItemForPreamble({
			...base,
			content: 'Check the diff.\nSecond line.',
			defaultArguments: undefined,
		});
		const result = tryExpandSelectablePromptLocally(
			item,
			{ type: 'value', value: 'only src/ files' },
			immediate(),
		);
		expect(result).toEqual({
			kind: 'expanded',
			expandedText: 'Check the diff.\nSecond line.\n\nonly src/ files',
		});

		const defaultResult = tryExpandSelectablePromptLocally(item, { type: 'default' }, immediate());
		expect(defaultResult).toEqual({
			kind: 'expanded',
			expandedText: 'Check the diff.\nSecond line.',
		});
	});

	it('does not append trailing words when {{arguments}} takes them or when only escaped token remains', () => {
		const usesArgs = paletteItemForPreamble({ ...base, content: 'Do {{arguments}} now' });
		expect(
			tryExpandSelectablePromptLocally(usesArgs, { type: 'value', value: 'x' }, immediate()),
		).toEqual({ kind: 'expanded', expandedText: 'Do x now' });

		const escapedOnly = paletteItemForPreamble({ ...base, content: 'Literal \\{{arguments}}' });
		expect(
			tryExpandSelectablePromptLocally(escapedOnly, { type: 'value', value: 'typed' }, immediate()),
		).toEqual({ kind: 'expanded', expandedText: 'Literal {{arguments}}\n\ntyped' });
	});

	it('falls back to the server for project_path and immediate dates, and validates length', () => {
		expect(
			tryExpandSelectablePromptLocally(
				paletteItemForPreamble(base),
				{ type: 'default' },
				immediate(),
			),
		).toEqual({ kind: 'fallback' });
		const dated = paletteItemForPreamble({ ...base, content: 'Today {{current_date}}' });
		expect(tryExpandSelectablePromptLocally(dated, { type: 'default' }, immediate())).toEqual({
			kind: 'fallback',
		});

		const tooLong = tryExpandSelectablePromptLocally(
			paletteItemForPreamble({ ...base, content: 'Plain text' }),
			{ type: 'value', value: 'a'.repeat(32_001) },
			immediate(),
		);
		expect(tooLong.kind).toBe('error');
	});

	it('keeps chat_id and dates literal in scheduled mode while filling arguments and escaping runtime tokens', () => {
		const item = paletteItemForPreamble({
			...base,
			content: 'On {{current_date}} run {{arguments}} for {{chat_id}}',
			defaultArguments: 'standup',
		});
		expect(
			tryExpandSelectablePromptLocally(item, { type: 'default' }, { kind: 'scheduled' }),
		).toEqual({
			kind: 'expanded',
			expandedText: 'On {{current_date}} run standup for {{chat_id}}',
		});
		expect(
			tryExpandSelectablePromptLocally(
				item,
				{ type: 'value', value: 'literal {{chat_id}}' },
				{ kind: 'scheduled' },
			),
		).toEqual({
			kind: 'expanded',
			expandedText: 'On {{current_date}} run literal \\{{chat_id}} for {{chat_id}}',
		});
	});

	it('detects stale prompts against the loaded catalog and server source metadata', () => {
		const item = paletteItemForPreamble(base);
		const fresh: PreambleCatalogLookup = { hasLoaded: true, preambles: [base] };
		expect(isPromptSelectionStale(item, fresh)).toBe(false);
		expect(
			isPromptSelectionStale(item, fresh, {
				sourceId: item.id,
				sourceUpdatedAt: '2026-01-01T00:00:00Z',
			}),
		).toBe(false);
		expect(
			isPromptSelectionStale(item, fresh, {
				sourceId: item.id,
				sourceUpdatedAt: '2026-01-02T00:00:00.000Z',
			}),
		).toBe(true);
		expect(isPromptSelectionStale(item, { hasLoaded: false, preambles: [base] })).toBe(true);
		expect(isPromptSelectionStale(item, { hasLoaded: true, preambles: [] })).toBe(true);
		expect(
			isPromptSelectionStale(item, {
				hasLoaded: true,
				preambles: [{ ...base, updatedAt: '2026-01-02T00:00:00.000Z' }],
			}),
		).toBe(true);
	});
});
