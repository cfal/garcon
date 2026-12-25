import { getGitComparisonFileBodies } from '$lib/git/review/git-review-documents.js';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	getGitComparisonFreshness,
	getGitComparisonSnapshot,
	type GitComparisonSnapshotReady,
} from '$lib/api/git-comparison.js';
import { GitComparisonController } from '../git-comparison.svelte.js';

vi.mock('$lib/git/review/git-review-documents.js', () => ({
	getGitComparisonFileBodies: vi.fn(),
} satisfies Pick<
	typeof import('$lib/git/review/git-review-documents.js'),
	'getGitComparisonFileBodies'
>));

vi.mock('$lib/api/git-comparison.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/git-comparison.js')>();
	return {
		document: { executorId: 'local', instanceId: 'test-instance', documentId: 'comparison-doc' },
		...actual,
		getGitComparisonFreshness: vi.fn(),
		getGitComparisonSnapshot: vi.fn(),
	};
});

const limits = {
	maxSummaryFiles: 10_000,
	maxBodyBatchFiles: 24,
	maxLoadedRows: 100_000,
	maxLoadedPatchBytes: 10_000_000,
	maxFileRows: 50_000,
	maxFilePatchBytes: 5_000_000,
	maxLineBytes: 20_000,
	maxContextLines: 20,
	bodyConcurrency: 4,
};

function workingTreeSnapshot(): GitComparisonSnapshotReady {
	return {
		document: { executorId: 'local', instanceId: 'test-instance', documentId: 'comparison-doc' },
		status: 'ready',
		project: '/project',
		repoRoot: '/project',
		documentId: 'comparison-doc',
		mode: 'direct',
		from: {
			kind: 'revision',
			requestedRevision: 'main',
			label: 'main',
			hash: 'a'.repeat(40),
			shortHash: 'aaaaaaa',
		},
		to: {
			kind: 'working-tree',
			label: 'Working Tree',
			branch: 'main',
			headHash: 'a'.repeat(40),
			fingerprint: 'v1:old',
			shortFingerprint: 'old',
		},
		effectiveFromHash: 'a'.repeat(40),
		files: [],
		limits,
		firstBodyCandidates: [],
	};
}

function workingTreeSnapshotWithFile(): GitComparisonSnapshotReady {
	return {
		...workingTreeSnapshot(),
		files: [
			{
				path: 'src/a.ts',
				status: 'modified',
				rawStatus: 'M',
				category: 'normal',
				additions: 1,
				deletions: 0,
				estimatedRows: 2,
				bodyState: 'unloaded',
				bodyFingerprint: 'body-a',
				isGenerated: false,
				isBinary: false,
				isTooLarge: false,
			},
		],
	};
}

function revisionSnapshotWithFile(): GitComparisonSnapshotReady {
	return {
		...workingTreeSnapshotWithFile(),
		to: {
			kind: 'revision',
			requestedRevision: 'feature',
			label: 'feature',
			hash: 'b'.repeat(40),
			shortHash: 'bbbbbbb',
		},
	};
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (reason?: unknown) => void;
	const promise = new Promise<T>((promiseResolve, promiseReject) => {
		resolve = promiseResolve;
		reject = promiseReject;
	});
	return { promise, resolve, reject };
}

describe('GitComparisonController', () => {
	beforeEach(() => vi.clearAllMocks());

	it('opens Changes comparisons as HEAD to the complete Working Tree', () => {
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: 'HEAD',
			toKind: 'working-tree',
		});
		comparison.dialogOpen = true;

		expect(comparison.dialogOpen).toBe(true);
		expect(comparison.fromRevision).toBe('HEAD');
		expect(comparison.toKind).toBe('working-tree');
		expect(comparison.mode).toBe('direct');
	});

	it('forces direct mode for Working Tree and swaps only revision endpoints', () => {
		const comparison = new GitComparisonController();
		comparison.toKind = 'revision';
		comparison.fromRevision = 'main';
		comparison.toRevision = 'feature';
		comparison.mode = 'merge-base';
		comparison.swapRevisions();
		expect([comparison.fromRevision, comparison.toRevision]).toEqual(['feature', 'main']);

		comparison.setToKind('working-tree');
		comparison.swapRevisions();
		expect(comparison.mode).toBe('direct');
		expect([comparison.fromRevision, comparison.toRevision]).toEqual(['feature', 'main']);
	});

	it('exposes requested revision names rather than resolved hashes', async () => {
		const original = revisionSnapshotWithFile();
		if (original.to.kind !== 'revision') throw new Error('Expected a revision snapshot.');
		const snapshot = {
			...original,
			mode: 'merge-base' as const,
			from: { ...original.from, requestedRevision: 'origin/main' },
			to: { ...original.to, requestedRevision: 'HEAD' },
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: 'origin/main',
			toKind: 'revision',
			toRevision: 'HEAD',
			mode: 'merge-base',
		});

		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		expect(comparison.confirmedSpecification).toEqual({
			fromRevision: 'origin/main',
			toKind: 'revision',
			toRevision: 'HEAD',
			mode: 'merge-base',
		});
		expect(comparison.confirmedSpecification?.fromRevision).not.toBe(snapshot.from.hash);
	});

	it('normalizes confirmed Working Tree comparisons and clears them on reset', async () => {
		const snapshot = {
			...workingTreeSnapshot(),
			from: { ...workingTreeSnapshot().from, requestedRevision: 'origin/main' },
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'origin/main', toKind: 'working-tree' });

		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		expect(comparison.confirmedSpecification).toEqual({
			fromRevision: 'origin/main',
			toKind: 'working-tree',
			mode: 'direct',
		});

		comparison.reset();
		expect(comparison.confirmedSpecification).toBeNull();
	});

	it('keeps the prior confirmed specification after a failed request', async () => {
		vi.mocked(getGitComparisonSnapshot)
			.mockResolvedValueOnce(workingTreeSnapshot())
			.mockResolvedValueOnce({
				status: 'not-found',
				project: '/project',
				endpoint: 'from',
				revision: 'missing',
				message: 'Missing revision.',
			});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		const confirmed = comparison.confirmedSpecification;

		comparison.setSpecification({ fromRevision: 'missing', toKind: 'working-tree' });
		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(false);
		expect(comparison.confirmedSpecification).toEqual(confirmed);
	});

	it('loads a frozen Working Tree comparison and detects later changes', async () => {
		const snapshot = { ...workingTreeSnapshot(), repoRoot: '/repo' };
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFileBodies).mockResolvedValue({
			status: 'ready',
			documentId: snapshot.documentId,
			files: {},
			errors: {},
			deferredFiles: [],
		});
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['to'],
			fromHash: snapshot.from.hash,
			to: { kind: 'working-tree', fingerprint: 'v1:new' },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		performance.clearMeasures('garcon.git-review.snapshot');
		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		expect(performance.getEntriesByName('garcon.git-review.snapshot', 'measure')).toHaveLength(1);
		expect(comparison.snapshot?.documentId).toBe('comparison-doc');
		expect(comparison.dialogOpen).toBe(false);
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });
		expect(getGitComparisonFreshness).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/repo' }),
			{ kind: 'revision', revision: 'main', hash: 'a'.repeat(40) },
			{ kind: 'working-tree', fingerprint: 'v1:old' },
		);
		expect(comparison.staleMessage).toContain('Working Tree changed');
	});

	it('marks a frozen revision comparison stale when HEAD moves', async () => {
		const original = revisionSnapshotWithFile();
		const snapshot = {
			...original,
			from: {
				...original.from,
				requestedRevision: 'origin/main',
				label: 'origin/main',
			},
			to: {
				kind: 'revision' as const,
				requestedRevision: 'HEAD',
				label: 'HEAD',
				hash: 'b'.repeat(40),
				shortHash: 'bbbbbbb',
			},
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['to'],
			fromHash: snapshot.from.hash,
			to: { kind: 'revision', hash: 'c'.repeat(40) },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: 'origin/main',
			toKind: 'revision',
			toRevision: 'HEAD',
		});
		comparison.dialogOpen = true;

		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		expect(getGitComparisonFreshness).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			{ kind: 'revision', revision: 'origin/main', hash: 'a'.repeat(40) },
			{ kind: 'revision', revision: 'HEAD', hash: 'b'.repeat(40) },
		);
		expect(comparison.document.isStale).toBe(true);
		expect(comparison.staleMessage).toContain('selected revision moved');
	});

	it('detects a moved From revision in a Working Tree comparison', async () => {
		const snapshot = workingTreeSnapshot();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['from'],
			fromHash: 'c'.repeat(40),
			to: { kind: 'working-tree', fingerprint: 'v1:old' },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		expect(comparison.document.isStale).toBe(true);
		expect(comparison.staleMessage).toContain('selected revision moved');
	});

	it('does not poll a revision comparison whose requested values are resolved hashes', async () => {
		const original = revisionSnapshotWithFile();
		if (original.to.kind !== 'revision') throw new Error('Expected a revision snapshot.');
		const snapshot = {
			...original,
			from: { ...original.from, requestedRevision: original.from.hash },
			to: { ...original.to, requestedRevision: original.to.hash },
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: snapshot.from.hash,
			toKind: 'revision',
			toRevision: snapshot.to.hash,
		});
		comparison.dialogOpen = true;

		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		expect(getGitComparisonFreshness).not.toHaveBeenCalled();
		expect(comparison.document.isStale).toBe(false);
	});

	it('does not report operational freshness failures as content staleness', async () => {
		const snapshot = workingTreeSnapshot();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFreshness).mockRejectedValue(new Error('Freshness unavailable.'));
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(true);
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		expect(comparison.staleMessage).toBeNull();
		expect(comparison.document.isStale).toBe(false);
	});

	it('clears a transient body load error after a successful retry', async () => {
		const snapshot = {
			...workingTreeSnapshotWithFile(),
			firstBodyCandidates: ['src/a.ts'],
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFileBodies)
			.mockRejectedValueOnce(new Error('temporary network failure'))
			.mockResolvedValueOnce({
				status: 'ready',
				documentId: snapshot.documentId,
				files: {},
				errors: {},
				deferredFiles: [],
			});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		await vi.waitFor(() => expect(comparison.bodyError).toContain('temporary network failure'));
		comparison.focusFile('src/a.ts');
		await vi.waitFor(() => expect(getGitComparisonFileBodies).toHaveBeenCalledTimes(2));
		await vi.waitFor(() => expect(comparison.bodyError).toBeNull());
	});

	it('preserves typed endpoint and merge-base failures for dialog recovery', async () => {
		vi.mocked(getGitComparisonSnapshot)
			.mockResolvedValueOnce({
				status: 'not-found',
				project: '/project',
				endpoint: 'from',
				revision: 'missing',
				message: 'The From revision was not found in this repository.',
			})
			.mockResolvedValueOnce({
				status: 'no-merge-base',
				project: '/project',
				from: workingTreeSnapshot().from,
				to: {
					kind: 'revision',
					requestedRevision: 'other',
					label: 'other',
					hash: 'b'.repeat(40),
					shortHash: 'bbbbbbb',
				},
				message: 'These revisions do not have a common ancestor.',
			});
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: 'missing',
			toKind: 'revision',
			toRevision: 'other',
			mode: 'merge-base',
		});
		comparison.dialogOpen = true;

		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(false);
		expect(comparison.errorEndpoint).toBe('from');
		expect(await comparison.compare({ executorId: 'local', projectPath: '/project' })).toBe(false);
		expect(comparison.errorStatus).toBe('no-merge-base');
		expect(comparison.errorEndpoint).toBeNull();
	});

	it('keeps the frozen stale document visible when refresh fails', async () => {
		const snapshot = workingTreeSnapshot();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValueOnce(snapshot).mockResolvedValueOnce({
			status: 'working-tree-changing',
			project: '/project',
			message: 'The Working Tree is still changing.',
		});
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['to'],
			fromHash: snapshot.from.hash,
			to: { kind: 'working-tree', fingerprint: 'v1:new' },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		await comparison.refresh({ executorId: 'local', projectPath: '/project' });
		expect(comparison.snapshot?.documentId).toBe(snapshot.documentId);
		expect(comparison.staleMessage).toContain('Working Tree changed');
		expect(comparison.document.isStale).toBe(true);
	});

	it('discards canceled endpoint edits before refreshing', async () => {
		const snapshot = workingTreeSnapshot();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });

		comparison.editComparison();
		comparison.fromRevision = 'canceled-edit';
		comparison.closeDialog();
		await comparison.refresh({ executorId: 'local', projectPath: '/project' });

		expect(comparison.fromRevision).toBe('main');
		expect(vi.mocked(getGitComparisonSnapshot).mock.calls[1]?.[1]).toEqual({
			kind: 'revision',
			revision: 'main',
		});
	});

	it('aborts and closes an in-flight comparison from the dialog close action', async () => {
		const pending = deferred<GitComparisonSnapshotReady>();
		vi.mocked(getGitComparisonSnapshot).mockReturnValue(pending.promise);
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		const request = comparison.compare({ executorId: 'local', projectPath: '/project' });
		await vi.waitFor(() => expect(getGitComparisonSnapshot).toHaveBeenCalledOnce());
		const signal = vi.mocked(getGitComparisonSnapshot).mock.calls[0]?.[4]?.signal;
		comparison.closeDialog();

		expect(signal?.aborted).toBe(true);
		expect(comparison.dialogOpen).toBe(false);
		expect(comparison.isLoading).toBe(false);
		pending.resolve(workingTreeSnapshot());
		expect(await request).toBe(false);
		expect(comparison.snapshot).toBeNull();
	});

	it('uses caller display options for the first snapshot request', async () => {
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(workingTreeSnapshot());
		const comparison = new GitComparisonController();
		comparison.setSpecification(
			{ fromRevision: 'main', toKind: 'working-tree' },
			{ diffMode: 'split', contextLines: 12 },
		);
		comparison.dialogOpen = true;

		await comparison.compare({ executorId: 'local', projectPath: '/project' });

		expect(getGitComparisonSnapshot).toHaveBeenCalledOnce();
		expect(vi.mocked(getGitComparisonSnapshot).mock.calls[0]?.[4]).toMatchObject({ context: 12 });
	});

	it('restarts an in-flight snapshot when the context setting changes', async () => {
		const first = deferred<GitComparisonSnapshotReady>();
		const second = {
			...workingTreeSnapshot(),
			documentId: 'comparison-doc-new-context',
		};
		vi.mocked(getGitComparisonSnapshot)
			.mockReturnValueOnce(first.promise)
			.mockResolvedValueOnce(second);
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		const firstRequest = comparison.compare({ executorId: 'local', projectPath: '/project' });
		const firstSignal = vi.mocked(getGitComparisonSnapshot).mock.calls[0]?.[4]?.signal;

		comparison.setDisplayOptions({ executorId: 'local', projectPath: '/project' }, 'unified', 12);

		await vi.waitFor(() => expect(getGitComparisonSnapshot).toHaveBeenCalledTimes(2));
		await vi.waitFor(() =>
			expect(comparison.snapshot?.documentId).toBe('comparison-doc-new-context'),
		);
		expect(firstSignal?.aborted).toBe(true);
		expect(vi.mocked(getGitComparisonSnapshot).mock.calls[1]?.[4]).toMatchObject({
			context: 12,
		});
		first.resolve(workingTreeSnapshot());
		expect(await firstRequest).toBe(false);
		expect(comparison.snapshot?.documentId).toBe('comparison-doc-new-context');
	});

	it('refreshes an expired comparison document once without retrying indefinitely', async () => {
		const first = {
			...workingTreeSnapshotWithFile(),
			firstBodyCandidates: ['src/a.ts'],
		};
		const second = {
			...first,
			documentId: 'comparison-doc-recovered',
		};
		vi.mocked(getGitComparisonSnapshot).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
		vi.mocked(getGitComparisonFileBodies)
			.mockResolvedValueOnce({
				status: 'document-expired',
				documentId: first.documentId,
				message: 'This comparison expired.',
			})
			.mockResolvedValueOnce({
				status: 'document-expired',
				documentId: second.documentId,
				message: 'This comparison expired.',
			});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;

		await comparison.compare({ executorId: 'local', projectPath: '/project' });

		await vi.waitFor(() => expect(getGitComparisonSnapshot).toHaveBeenCalledTimes(2));
		await vi.waitFor(() => expect(getGitComparisonFileBodies).toHaveBeenCalledTimes(2));
		expect(getGitComparisonSnapshot).toHaveBeenCalledTimes(2);
		expect(comparison.staleMessage).toBe('This comparison expired.');
	});

	it('requires explicit refresh before applying context changes to a Working Tree snapshot', async () => {
		const snapshot = workingTreeSnapshotWithFile();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFileBodies).mockResolvedValue({
			status: 'ready',
			documentId: snapshot.documentId,
			files: {},
			errors: {},
			deferredFiles: [],
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });

		comparison.setDisplayOptions({ executorId: 'local', projectPath: '/project' }, 'unified', 12);
		expect(getGitComparisonSnapshot).toHaveBeenCalledOnce();
		expect(comparison.staleMessage).toContain('Refresh the comparison');
		comparison.focusFile('src/a.ts');
		await vi.waitFor(() => expect(getGitComparisonFileBodies).toHaveBeenCalledOnce());

		expect(vi.mocked(getGitComparisonFileBodies).mock.calls[0]?.[5]).toMatchObject({ context: 5 });
		await comparison.refresh({ executorId: 'local', projectPath: '/project' });
		expect(getGitComparisonSnapshot).toHaveBeenCalledTimes(2);
		expect(vi.mocked(getGitComparisonSnapshot).mock.calls[1]?.[4]).toMatchObject({ context: 12 });
	});

	it('keeps an open revision comment when a context change is requested', async () => {
		const snapshot = revisionSnapshotWithFile();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		const comparison = new GitComparisonController();
		comparison.setSpecification({
			fromRevision: 'main',
			toKind: 'revision',
			toRevision: 'feature',
		});
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		comparison.document.openCommentComposer('src/a.ts', 'after', 1);
		comparison.document.setCommentBody('Keep this draft');
		comparison.document.setCommentSeverity('blocker');

		comparison.setDisplayOptions({ executorId: 'local', projectPath: '/project' }, 'unified', 12);

		expect(getGitComparisonSnapshot).toHaveBeenCalledOnce();
		expect(comparison.document.contextLines).toBe(5);
		expect(comparison.document.commentComposer).toMatchObject({
			open: true,
			body: 'Keep this draft',
			severity: 'blocker',
		});
		expect(comparison.document.commentError).toBe(
			'Add or close the open comment in this or another Git view before changing context lines.',
		);
	});

	it('preserves stale Working Tree content and an open comment across context changes', async () => {
		const snapshot = workingTreeSnapshotWithFile();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['to'],
			fromHash: snapshot.from.hash,
			to: { kind: 'working-tree', fingerprint: 'v1:new' },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		comparison.document.openCommentComposer('src/a.ts', 'after', 1);
		comparison.document.setCommentBody('Keep this draft');
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		comparison.setDisplayOptions({ executorId: 'local', projectPath: '/project' }, 'unified', 12);

		expect(getGitComparisonSnapshot).toHaveBeenCalledOnce();
		expect(comparison.document.isStale).toBe(true);
		expect(comparison.staleMessage).toContain('Working Tree changed');
		expect(comparison.document.commentComposer.body).toBe('Keep this draft');
	});

	it('upgrades a context refresh notice when the Working Tree later changes', async () => {
		const snapshot = workingTreeSnapshotWithFile();
		vi.mocked(getGitComparisonSnapshot).mockResolvedValue(snapshot);
		vi.mocked(getGitComparisonFreshness).mockResolvedValue({
			status: 'ready',
			project: '/project',
			changedEndpoints: ['to'],
			fromHash: snapshot.from.hash,
			to: { kind: 'working-tree', fingerprint: 'v1:new' },
		});
		const comparison = new GitComparisonController();
		comparison.setSpecification({ fromRevision: 'main', toKind: 'working-tree' });
		comparison.dialogOpen = true;
		await comparison.compare({ executorId: 'local', projectPath: '/project' });
		comparison.setDisplayOptions({ executorId: 'local', projectPath: '/project' }, 'unified', 12);

		expect(comparison.staleMessage).toContain('Refresh the comparison');
		await comparison.checkFreshness({ executorId: 'local', projectPath: '/project' });

		expect(comparison.document.isStale).toBe(true);
		expect(comparison.staleMessage).toContain('Working Tree changed');
	});
});
