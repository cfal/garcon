import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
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
	semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py',
	files: {
		'main.py': 'workflow(name="Synthetic import", run=run)\n',
		'lib/helper.py': '\uFEFF# helper\r\ngreeting = "caf\u00e9 \u{1F600}"\r\n',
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
		expect(JSON.parse(text)).toEqual({ semanticsVersion: WORKFLOW_SEMANTICS, entry: BUNDLE.entry, files: BUNDLE.files });
		expect(Object.keys(JSON.parse(text).files)).toEqual([
			'lib/helper.py',
			'main.py',
			'prompts/draft.md',
		]);
	});

	it('round-trips an explicit bundle semantics pin and rejects unknown pins', () => {
		const pinned: WorkflowBundle = { ...BUNDLE, semanticsVersion: 'garcon-workflows/4 monty-1.7.0' };
		expect(parseWorkflowSourceFile(workflowSourceFileText(pinned))).toStrictEqual({ ok: true, bundle: pinned });
		expect(problem(JSON.stringify({ ...BUNDLE, semanticsVersion: 'unknown' }))).toEqual({ kind: 'not-bundle' });
	});

	it('refuses anything other than a bounded bundle', () => {
		expect(problem(JSON.stringify({ entry: BUNDLE.entry, files: BUNDLE.files }))).toEqual({ kind: 'not-bundle' });
		expect(problem(JSON.stringify({ ...BUNDLE, entry: 'prompts/draft.md' }))).toEqual({
			kind: 'invalid-path', path: 'prompts/draft.md',
		});
		expect(problem('{')).toEqual({ kind: 'not-json' });
		expect(problem('[]')).toEqual({ kind: 'not-bundle' });
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py' }))).toEqual({ kind: 'not-bundle' });
		for (const extra of ['inputs', 'scenario', 'definitionId', 'credentials', 'runId']) {
			expect(problem(JSON.stringify({ ...BUNDLE, [extra]: {} }))).toEqual({ kind: 'not-bundle' });
		}
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 1, files: {} }))).toEqual({ kind: 'not-bundle' });
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: [] }))).toEqual({
			kind: 'not-bundle',
		});
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: {} }))).toEqual({
			kind: 'file-count',
		});
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'missing.py', files: BUNDLE.files }))).toEqual({
			kind: 'missing-entry',
		});
	});

	it('refuses unnormalized paths and non-text contents', () => {
		for (const path of [
			'../escape.py',
			'/abs.py',
			'lib//x.py',
			'./main.py',
			'lib\\x.py',
			'C:/x.py',
		]) {
			expect(
				problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': '', [path]: '' } })),
			).toEqual({
				kind: 'invalid-path',
				path,
			});
		}
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 7 } }))).toEqual({
			kind: 'not-text',
			path: 'main.py',
		});
		expect(problem('{"semanticsVersion":"garcon-workflows/4 monty-1.7.0","entry":"main.py","files":{"main.py":"\\ud800"}}')).toEqual({
			kind: 'not-text',
			path: 'main.py',
		});
	});

	it('refuses paths that differ only by letter case, like capture and publication', () => {
		expect(
			problem(
				JSON.stringify({
					semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py',
					files: { 'main.py': '', 'Lib/x.py': '', 'lib/X.py': '' },
				}),
			),
		).toEqual({ kind: 'duplicate-path', path: 'lib/X.py' });
	});

	it('enforces the shared file, byte and file-size limits', () => {
		const files = Object.fromEntries(
			Array.from({ length: WORKFLOW_MAX_BUNDLE_FILES + 1 }, (_, index) => [`f${index}.py`, '']),
		);
		expect(problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'f0.py', files }))).toEqual({ kind: 'file-count' });
		const half = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES / 2);
		expect(
			problem(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'a.py', files: { 'a.py': half, 'b.py': half } })),
		).toEqual({ kind: 'over-limit' });
		const fits = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES - 'a.py'.length);
		expect(
			parseWorkflowSourceFile(JSON.stringify({ semanticsVersion: WORKFLOW_SEMANTICS, entry: 'a.py', files: { 'a.py': fits } })).ok,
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

it('round-trips named models without importing policy or executor settings', () => {
	const reviewer = { kind: 'model', executorId: 'local', thinkingMode: null, agentId: 'example', model: 'review', apiProviderId: 'provider', modelEndpointId: 'endpoint' };
	const inputDefaults = { reviewer };
	const text = workflowSourceFileText({ ...BUNDLE, runDefaults: { inputDefaults, permissionMode: 'plan' } });
	expect(parseWorkflowSourceFile(text)).toEqual({ ok: true, bundle: { ...BUNDLE, runDefaults: { inputDefaults } } });
	for (const invalid of [null, [], 'invalid']) {
		expect(problem(JSON.stringify({ ...BUNDLE, runDefaults: { inputDefaults: invalid } })))
			.toEqual({ kind: 'not-bundle' });
	}
});
