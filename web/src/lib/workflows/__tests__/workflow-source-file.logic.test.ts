import { describe, expect, it } from 'vitest';
import {
	WORKFLOW_MAX_BUNDLE_BYTES,
	WORKFLOW_MAX_BUNDLE_FILES,
	type WorkflowBundle,
} from '$shared/workflow-types';
import {
	WORKFLOW_SOURCE_FILE_MAX_BYTES,
	parseWorkflowSourceFile,
	workflowSourceFileName,
	workflowSourceFileText,
} from '../source/workflow-source-file.js';

const BUNDLE: WorkflowBundle = {
	entry: 'main.lua',
	files: {
		'main.lua': 'return workflow { name = "Synthetic import" }\n',
		'lib/helper.lua': '\uFEFF-- helper\r\nreturn { greeting = "caf\u00e9 \u{1F600}" }\r\n',
		'prompts/draft.md': 'Line with "quotes", tabs\tand \\ backslashes.\n',
	},
};

function problem(text: string) {
	const result = parseWorkflowSourceFile(text);
	if (result.ok) throw new Error('expected a refusal');
	return result.problem;
}

describe('workflow source files', () => {
	it('round-trips every file byte for byte and serializes deterministically', () => {
		const text = workflowSourceFileText(BUNDLE);
		const parsed = parseWorkflowSourceFile(text);
		expect(parsed).toEqual({ ok: true, bundle: BUNDLE });
		if (!parsed.ok) return;
		expect(workflowSourceFileText(parsed.bundle)).toBe(text);
		expect(JSON.parse(text)).toEqual({ entry: BUNDLE.entry, files: BUNDLE.files });
		expect(Object.keys(JSON.parse(text).files)).toEqual([
			'lib/helper.lua',
			'main.lua',
			'prompts/draft.md',
		]);
	});

	it('round-trips an explicit bundle semantics pin and rejects unknown pins', () => {
		const pinned: WorkflowBundle = { ...BUNDLE, semanticsVersion: 'garcon-workflows/2 lua-5.4' };
		expect(parseWorkflowSourceFile(workflowSourceFileText(pinned))).toStrictEqual({ ok: true, bundle: pinned });
		expect(problem(JSON.stringify({ ...BUNDLE, semanticsVersion: 'unknown' }))).toEqual({ kind: 'not-bundle' });
	});

	it('refuses anything other than a bounded bundle', () => {
		expect(problem('{')).toEqual({ kind: 'not-json' });
		expect(problem('[]')).toEqual({ kind: 'not-bundle' });
		expect(problem(JSON.stringify({ entry: 'main.lua' }))).toEqual({ kind: 'not-bundle' });
		for (const extra of ['inputs', 'scenario', 'definitionId', 'credentials', 'runId']) {
			expect(problem(JSON.stringify({ ...BUNDLE, [extra]: {} }))).toEqual({ kind: 'not-bundle' });
		}
		expect(problem(JSON.stringify({ entry: 1, files: {} }))).toEqual({ kind: 'not-bundle' });
		expect(problem(JSON.stringify({ entry: 'main.lua', files: [] }))).toEqual({
			kind: 'not-bundle',
		});
		expect(problem(JSON.stringify({ entry: 'main.lua', files: {} }))).toEqual({
			kind: 'file-count',
		});
		expect(problem(JSON.stringify({ entry: 'missing.lua', files: BUNDLE.files }))).toEqual({
			kind: 'missing-entry',
		});
	});

	it('refuses unnormalized paths and non-text contents', () => {
		for (const path of [
			'../escape.lua',
			'/abs.lua',
			'lib//x.lua',
			'./main.lua',
			'lib\\x.lua',
			'C:/x.lua',
		]) {
			expect(
				problem(JSON.stringify({ entry: 'main.lua', files: { 'main.lua': '', [path]: '' } })),
			).toEqual({
				kind: 'invalid-path',
				path,
			});
		}
		expect(problem(JSON.stringify({ entry: 'main.lua', files: { 'main.lua': 7 } }))).toEqual({
			kind: 'not-text',
			path: 'main.lua',
		});
		expect(problem('{"entry":"main.lua","files":{"main.lua":"\\ud800"}}')).toEqual({
			kind: 'not-text',
			path: 'main.lua',
		});
	});

	it('refuses paths that differ only by letter case, like capture and publication', () => {
		expect(
			problem(
				JSON.stringify({
					entry: 'main.lua',
					files: { 'main.lua': '', 'Lib/x.lua': '', 'lib/X.lua': '' },
				}),
			),
		).toEqual({ kind: 'duplicate-path', path: 'lib/X.lua' });
	});

	it('enforces the shared file, byte and file-size limits', () => {
		const files = Object.fromEntries(
			Array.from({ length: WORKFLOW_MAX_BUNDLE_FILES + 1 }, (_, index) => [`f${index}.lua`, '']),
		);
		expect(problem(JSON.stringify({ entry: 'f0.lua', files }))).toEqual({ kind: 'file-count' });
		const half = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES / 2);
		expect(
			problem(JSON.stringify({ entry: 'a.lua', files: { 'a.lua': half, 'b.lua': half } })),
		).toEqual({ kind: 'over-limit' });
		const fits = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES - 'a.lua'.length);
		expect(
			parseWorkflowSourceFile(JSON.stringify({ entry: 'a.lua', files: { 'a.lua': fits } })).ok,
		).toBe(true);
		expect(problem(' '.repeat(WORKFLOW_SOURCE_FILE_MAX_BYTES + 1))).toEqual({ kind: 'too-large' });
	});

	it('names downloads after the workflow without leaking path syntax', () => {
		expect(workflowSourceFileName('Review a release note')).toBe(
			'review-a-release-note.workflow.json',
		);
		expect(workflowSourceFileName('../../etc')).toBe('etc.workflow.json');
		expect(workflowSourceFileName('')).toBe('workflow.workflow.json');
	});
});
