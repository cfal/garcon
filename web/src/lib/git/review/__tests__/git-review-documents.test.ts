import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getGitCommitSnapshot, getGitWorkbenchSnapshot } from '$lib/api/git.js';
import { getGitComparisonSnapshot } from '$lib/api/git-comparison.js';
import { gitDocumentKey } from '$lib/api/git-client.js';
import { getGitReviewDocumentFileBodies } from '../git-review-documents.js';
import {
	measureGitReviewSnapshot,
	pendingGitReviewViewportMilestones,
} from '../git-review-performance.js';

const target = { executorId: 'worker', projectPath: '/project' };
const scope = { executorId: target.executorId, instanceId: 'instance' };
const request = vi.fn<typeof fetch>();

beforeEach(() => {
	performance.clearMarks();
	performance.clearMeasures();
	request.mockReset();
	vi.stubGlobal('fetch', request);
});

afterEach(() => vi.unstubAllGlobals());

function measures(phase: string) {
	return performance.getEntriesByName('garcon.git-review.' + phase, 'measure');
}

it.each(['commit', 'comparison', 'workbench'] as const)(
	'tracks the scoped %s document through visible and prefetched bodies',
	async (documentId) => {
		const document = { ...scope, documentId };
		const key = gitDocumentKey(document);
		request.mockResolvedValueOnce(
			Response.json({
				...scope,
				status: 'ready',
				...(documentId === 'workbench' ? { reviewSummary: { documentId } } : { documentId }),
			}),
		);
		if (documentId === 'workbench') {
			await measureGitReviewSnapshot(() => getGitWorkbenchSnapshot(target, 'unstaged'));
		} else if (documentId === 'comparison') {
			const from = { kind: 'revision', revision: 'main' } as const;
			await measureGitReviewSnapshot(() =>
				getGitComparisonSnapshot(target, from, { kind: 'working-tree' }, 'direct'),
			);
		} else {
			await measureGitReviewSnapshot(() => getGitCommitSnapshot(target, 'main'));
		}
		expect(measures('snapshot')).toHaveLength(1);
		expect(pendingGitReviewViewportMilestones(key)).toEqual({
			firstRow: true,
			viewportReady: true,
		});
		expect(pendingGitReviewViewportMilestones(documentId)).toBeNull();
		for (const purpose of ['visible', 'prefetch'] as const) {
			performance.clearMeasures();
			request.mockResolvedValueOnce(
				Response.json({
					...document,
					status: 'ready',
					files: {},
					errors: {},
					deferredFiles: [],
				}),
			);
			const result = await getGitReviewDocumentFileBodies(target, document, [], purpose);
			expect(result.documentId).toBe(key);
			expect(measures('body-' + purpose)).toHaveLength(1);
			expect(measures('json-decode')).toHaveLength(1);
			expect(measures(purpose + '-body-ready')).toHaveLength(1);
		}
		expect(performance.getEntriesByType('mark')).toHaveLength(0);
	},
);

it('finishes a rejected snapshot span without replacing the error', async () => {
	const error = new Error('offline');
	request.mockRejectedValueOnce(error);
	await expect(measureGitReviewSnapshot(() => getGitCommitSnapshot(target, 'main'))).rejects.toBe(
		error,
	);
	expect(measures('snapshot')).toHaveLength(1);
	expect(performance.getEntriesByType('mark')).toHaveLength(0);
});

it('finishes only the fetch span on HTTP errors and both spans on invalid JSON', async () => {
	const document = { ...scope, documentId: 'broken' };
	const load = () => getGitReviewDocumentFileBodies(target, document, ['file'], 'visible');
	request.mockResolvedValueOnce(Response.json({ error: 'denied' }, { status: 403 }));
	await expect(load()).rejects.toMatchObject({ status: 403 });
	expect(measures('body-visible')).toHaveLength(1);
	expect(measures('json-decode')).toHaveLength(0);
	performance.clearMeasures();
	request.mockResolvedValueOnce(new Response('{'));
	await expect(load()).rejects.toBeInstanceOf(SyntaxError);
	expect(measures('body-visible')).toHaveLength(1);
	expect(measures('json-decode')).toHaveLength(1);
	expect(measures('visible-body-ready')).toHaveLength(0);
	expect(performance.getEntriesByType('mark')).toHaveLength(0);
});
