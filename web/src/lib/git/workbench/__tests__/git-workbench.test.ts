import type { GitReviewFileBody } from '$lib/git/review/git-review-body-index.js';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { GitWorkbenchStore } from '$lib/git/workbench/git-workbench.svelte.js';
import { makeLineSelectionKey } from '$lib/git/review/git-line-selection.svelte.js';
import { createGitPatchIndex } from '$lib/git/review/git-patch-index.js';
import type {
	GitDiffActionTarget,
	GitWorkbenchTarget,
} from '$lib/git/workbench/git-workbench-types.js';
import type {
	GitReviewDocumentSummary,
	GitReviewFileSummary,
	GitTreeNode,
	GitWorkbenchSnapshotResponse,
} from '$lib/api/git.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';

vi.mock('$lib/git/review/git-review-documents.js', () => ({
	getGitReviewFileBodies: vi.fn(),
} satisfies Pick<
	typeof import('$lib/git/review/git-review-documents.js'),
	'getGitReviewFileBodies'
>));

vi.mock('$lib/api/git.js', () => ({
	getGitWorkbenchSnapshot: vi.fn(),
	getGitWorkingTreeFingerprint: vi.fn(),
	getGitConflicts: vi.fn(),
	getGitConflictDetails: vi.fn(),
	gitAcceptConflictSide: vi.fn(),
	gitMarkConflictResolved: vi.fn(),
	getGitStashes: vi.fn(),
	gitCreateStash: vi.fn(),
	gitApplyStash: vi.fn(),
	gitPopStash: vi.fn(),
	gitDropStash: vi.fn(),
	getGitFileHistory: vi.fn(),
	getGitBlame: vi.fn(),
	getGitGraph: vi.fn(),
	gitStageSelection: vi.fn(),
	gitStageHunk: vi.fn(),
	gitStagePaths: vi.fn(),
	gitDiscard: vi.fn(),
	gitDeleteUntracked: vi.fn(),
	gitInitialCommit: vi.fn(),
}));

vi.stubGlobal('localStorage', {
	getItem: () => 'claude',
	setItem: () => {},
	removeItem: () => {},
});

const gitApi = await import('$lib/api/git.js');
const review = vi.mocked(await import('$lib/git/review/git-review-documents.js'));
const mockedApi = vi.mocked(gitApi);

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function makeReviewSummary(
	paths: string[] = ['a.ts'],
	overrides: Partial<GitReviewDocumentSummary> = {},
): GitReviewDocumentSummary {
	return {
		document: {
			executorId: 'local',
			instanceId: 'test-instance',
			documentId: overrides.documentId ?? 'doc',
		},
		documentId: overrides.documentId ?? 'doc',
		project: overrides.project ?? '/project',
		mode: overrides.mode ?? 'working',
		context: overrides.context ?? 5,
		files: paths.map((path) => makeReviewFileSummary(path)),
		limits: {
			maxSummaryFiles: 10_000,
			maxBodyBatchFiles: 24,
			maxLoadedRows: 100_000,
			maxLoadedPatchBytes: 10_000_000,
			maxFileRows: 50_000,
			maxFilePatchBytes: 5_000_000,
			maxLineBytes: 20_000,
			maxContextLines: 50,
			bodyConcurrency: 4,
		},
		...overrides,
	};
}

function makeReviewFileSummary(
	path = 'a.ts',
	fingerprint = `fingerprint:${path}`,
): GitReviewFileSummary {
	return {
		path,
		indexStatus: ' ',
		workTreeStatus: 'M',
		category: 'normal',
		additions: 1,
		deletions: 0,
		estimatedRows: 2,
		bodyState: 'unloaded',
		bodyFingerprint: fingerprint,
		isGenerated: false,
		isBinary: false,
		isTooLarge: false,
	};
}

function makeReviewBody(
	path = 'a.ts',
	text = '',
	fingerprint = `fingerprint:${path}`,
): GitReviewFileBody {
	const patch = text ? `diff --git a/${path} b/${path}\n@@ -1 +1 @@\n ${text}\n` : '';
	return {
		patchDigest: 'a'.repeat(64),
		path,
		bodyFingerprint: fingerprint,
		bodyState: 'loaded',
		category: 'normal',
		isBinary: false,
		isTooLarge: false,
		renderedRowCount: text ? 2 : 0,
		patchBytes: patch.length,
		patch,
		patchIndex: createGitPatchIndex(patch),
	};
}

function makeReviewErrorBody(path = 'a.ts'): GitReviewFileBody {
	return {
		patchDigest: 'a'.repeat(64),
		path,
		bodyFingerprint: `fingerprint:${path}`,
		bodyState: 'error',
		category: 'normal',
		isBinary: false,
		isTooLarge: false,
		renderedRowCount: 0,
		patchBytes: 0,
		patch: null,
		patchIndex: null,
		error: 'Transient diff failure',
	};
}

function makeReviewBodies(paths: string[]) {
	return {
		status: 'ready' as const,
		documentId: 'doc',
		files: Object.fromEntries(paths.map((path) => [path, makeReviewBody(path, `body:${path}`)])),
		errors: {},
		deferredFiles: [],
	};
}

function makeTreeFile(path = 'a.ts') {
	return {
		path,
		name: path.split('/').pop() ?? path,
		kind: 'file' as const,
		staged: false,
		hasUnstaged: true,
		indexStatus: ' ' as const,
		workTreeStatus: 'M' as const,
		changeKind: 'modified' as const,
		unstagedFacet: {
			status: 'M' as const,
			changeKind: 'modified' as const,
			stats: { additions: 1, deletions: 0 },
		},
	};
}

function makeWorkbenchSnapshot({
	project = '/project',
	root = [makeTreeFile('a.ts')],
	hasCommits = true,
	summary,
	selectedFile,
	firstBodyCandidates = [],
	workbenchFingerprint = 'v1:baseline',
}: {
	project?: string;
	root?: GitTreeNode[];
	hasCommits?: boolean;
	summary?: GitReviewDocumentSummary;
	selectedFile?: string | null;
	firstBodyCandidates?: string[];
	workbenchFingerprint?: string;
} = {}): GitWorkbenchSnapshotResponse {
	const filePaths = root.filter((node) => node.kind === 'file').map((node) => node.path);
	const reviewSummary =
		summary ?? makeReviewSummary(filePaths.length > 0 ? filePaths : ['a.ts'], { project });
	return {
		status: 'ready',
		project,
		target: {
			executorId: 'local',
			projectPath: project,
			repoRoot: project,
			worktreePath: project,
			label: project.split('/').pop() || project,
			branch: 'main',
			source: 'chat-project',
		},
		tree: {
			root,
			hasCommits,
			statsState: 'loaded',
		},
		reviewSummary,
		selectedFile: selectedFile ?? reviewSummary.files[0]?.path ?? null,
		firstBodyCandidates,
		snapshotId: reviewSummary.documentId,
		workbenchFingerprint,
	};
}

function makeNotRepositorySnapshot(project = '/project'): GitWorkbenchSnapshotResponse {
	return {
		status: 'not-git-repository',
		project,
		target: null,
		tree: null,
		reviewSummary: null,
		selectedFile: null,
		firstBodyCandidates: [],
		message: 'Git is not initialized in this directory.',
	};
}

function makeTarget(projectPath = '/project'): GitWorkbenchTarget {
	return {
		executorId: 'local',
		projectPath,
		repoRoot: projectPath,
		worktreePath: projectPath,
		label: projectPath.split('/').pop() || projectPath,
		source: 'chat-project',
	};
}

function makeActionTarget(
	filePath = 'a.ts',
	mode: 'stage' | 'unstage' = 'stage',
): GitDiffActionTarget {
	return {
		proof: {
			document: { executorId: 'local', instanceId: 'test-instance', documentId: 'doc' },
			bodyFingerprint: `fingerprint:${filePath}`,
			patchDigest: 'a'.repeat(64),
		},
		filePath,
		tab: mode === 'stage' ? 'unstaged' : 'staged',
		mode,
		contextLines: 5,
	};
}

function makeFingerprint(fingerprint: string) {
	return {
		status: 'ready' as const,
		project: '/project',
		fingerprintVersion: 1 as const,
		fingerprint,
		changedPathCount: 1,
	};
}

describe('GitWorkbenchStore', () => {
	let wb: GitWorkbenchStore;

	beforeEach(() => {
		wb = new GitWorkbenchStore();
		vi.resetAllMocks();
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot());
		mockedApi.getGitWorkingTreeFingerprint.mockResolvedValue(makeFingerprint('v1:baseline'));
		review.getGitReviewFileBodies.mockResolvedValue({
			status: 'ready',
			documentId: 'doc',
			files: { 'a.ts': makeReviewBody('a.ts') },
			errors: {},
			deferredFiles: [],
		});
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	describe('snapshot loading', () => {
		it('keeps the newest of three refreshes busy after obsolete requests complete', async () => {
			await wb.setTarget(makeTarget());
			const requests = Array.from({ length: 3 }, () => deferred<GitWorkbenchSnapshotResponse>());
			for (const request of requests)
				mockedApi.getGitWorkbenchSnapshot.mockReturnValueOnce(request.promise);
			const refreshes = requests.map(() => wb.refresh({ reason: 'manual' }));
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(4);
			requests[1].resolve(makeWorkbenchSnapshot({ workbenchFingerprint: 'obsolete-2' }));
			await refreshes[1];
			requests[0].resolve(makeWorkbenchSnapshot({ workbenchFingerprint: 'obsolete-1' }));
			await refreshes[0];

			await wb.checkFreshness(makeTarget());
			expect(mockedApi.getGitWorkingTreeFingerprint).not.toHaveBeenCalled();
			expect(wb.loadedWorkbenchFingerprint).toBe('v1:baseline');
			expect(wb.files.isLoadingTree).toBe(true);

			requests[2].resolve(makeWorkbenchSnapshot({ workbenchFingerprint: 'latest' }));
			await refreshes[2];
			expect(wb.loadedWorkbenchFingerprint).toBe('latest');
			await wb.checkFreshness(makeTarget());
			expect(mockedApi.getGitWorkingTreeFingerprint).toHaveBeenCalledTimes(1);
		});

		it('cancels the error timer when dismissing, suspending or resetting', async () => {
			await wb.setTarget(makeTarget('/project'));
			vi.useFakeTimers();
			try {
				for (const clear of [() => wb.dismissError(), () => wb.suspend(), () => wb.reset()]) {
					const timers = vi.getTimerCount();
					wb.reportError('Synthetic error');
					expect(vi.getTimerCount()).toBe(timers + 1);
					clear();
					expect(vi.getTimerCount()).toBeLessThanOrEqual(timers);
					expect(wb.lastError).toBeNull();
				}
			} finally {
				vi.useRealTimers();
			}
		});

		it('reports initial loading until the first snapshot resolves', async () => {
			const snapshot = deferred<GitWorkbenchSnapshotResponse>();
			mockedApi.getGitWorkbenchSnapshot.mockReturnValueOnce(snapshot.promise);

			expect(wb.isInitialLoadPending).toBe(false);

			const load = wb.setTarget(makeTarget('/project'));
			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(1));

			expect(wb.isInitialLoadPending).toBe(true);

			snapshot.resolve(makeWorkbenchSnapshot({ root: [makeTreeFile('a.ts')] }));
			await load;

			expect(wb.isInitialLoadPending).toBe(false);
		});

		it('loads tree, summary, and selection from the workbench snapshot', async () => {
			const tree = [makeTreeFile('a.ts')];
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: tree }));

			performance.clearMeasures('garcon.git-review.snapshot');
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(performance.getEntriesByName('garcon.git-review.snapshot', 'measure')).toHaveLength(1);
			expect(wb.files.tree).toEqual(tree);
			expect(wb.files.hasCommits).toBe(true);
			expect(wb.files.selectedFile).toBe('a.ts');
			expect(wb.files.isLoadingTree).toBe(false);
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				'unstaged',
				5,
				expect.objectContaining({
					signal: expect.any(AbortSignal),
					selectedFile: null,
					bodyCandidateCount: 3,
				}),
			);
		});

		it('aborts and ignores stale snapshots when target changes', async () => {
			const staleSnapshot = deferred<GitWorkbenchSnapshotResponse>();
			const currentTree = [makeTreeFile('new.ts')];
			mockedApi.getGitWorkbenchSnapshot
				.mockReturnValueOnce(staleSnapshot.promise)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						project: '/project-b',
						root: currentTree,
						hasCommits: false,
					}),
				);

			const staleTarget = wb.setTarget({
				executorId: 'local',
				projectPath: '/project-a',
				repoRoot: '/repo',
				worktreePath: '/project-a',
				label: 'a',
				source: 'worktree',
			});
			const staleOptions = mockedApi.getGitWorkbenchSnapshot.mock.calls[0]?.[3] as RequestInit;
			const currentTarget = wb.setTarget({
				executorId: 'local',
				projectPath: '/project-b',
				repoRoot: '/repo',
				worktreePath: '/project-b',
				label: 'b',
				source: 'worktree',
			});

			expect(staleOptions.signal).toBeInstanceOf(AbortSignal);
			expect(staleOptions.signal?.aborted).toBe(true);
			await currentTarget;
			expect(wb.files.tree).toEqual(currentTree);
			staleSnapshot.resolve(
				makeWorkbenchSnapshot({
					project: '/project-a',
					root: [makeTreeFile('old.ts')],
				}),
			);
			await Promise.all([staleTarget, currentTarget]);

			expect(wb.target?.projectPath).toBe('/project-b');
			expect(wb.files.tree).toEqual(currentTree);
			expect(wb.files.hasCommits).toBe(false);
			expect(wb.files.isLoadingTree).toBe(false);
		});

		it('shows typed non-repository state from the snapshot response', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeNotRepositorySnapshot('/project'));

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(wb.repositoryError).toBe('Git is not initialized in this directory.');
			expect(wb.files.tree).toEqual([]);
			expect(wb.review.rowSource.rowsInRange(0, wb.review.rowSource.rowCount)).toEqual([]);
			expect(wb.loadedWorkbenchFingerprint).toBeNull();
			expect(wb.isExternallyStale).toBe(false);
			expect(review.getGitReviewFileBodies).not.toHaveBeenCalled();
		});

		it('stores the ready snapshot fingerprint as the freshness baseline', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					workbenchFingerprint: 'v1:loaded',
				}),
			);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(wb.loadedWorkbenchFingerprint).toBe('v1:loaded');
			expect(wb.latestWorkbenchFingerprint).toBe('v1:loaded');
			expect(wb.isExternallyStale).toBe(false);
		});

		it('keeps the workbench fresh when the polled fingerprint matches', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					workbenchFingerprint: 'v1:loaded',
				}),
			);
			mockedApi.getGitWorkingTreeFingerprint.mockResolvedValue({
				status: 'ready',
				project: '/project',
				fingerprintVersion: 1,
				fingerprint: 'v1:loaded',
				changedPathCount: 1,
			});

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			await wb.checkFreshness({ executorId: 'local', projectPath: '/project' });

			expect(wb.latestWorkbenchFingerprint).toBe('v1:loaded');
			expect(wb.isExternallyStale).toBe(false);
		});

		it('marks the workbench stale when the polled fingerprint changes', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					workbenchFingerprint: 'v1:loaded',
				}),
			);
			mockedApi.getGitWorkingTreeFingerprint.mockResolvedValue({
				status: 'ready',
				project: '/project',
				fingerprintVersion: 1,
				fingerprint: 'v1:changed',
				changedPathCount: 1,
			});

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			await wb.checkFreshness({ executorId: 'local', projectPath: '/project' });

			expect(wb.latestWorkbenchFingerprint).toBe('v1:changed');
			expect(wb.isExternallyStale).toBe(true);
		});

		it('ignores stale freshness responses after target changes', async () => {
			const staleFingerprint =
				deferred<Awaited<ReturnType<typeof gitApi.getGitWorkingTreeFingerprint>>>();
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						project: '/project-a',
						workbenchFingerprint: 'v1:a',
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						project: '/project-b',
						workbenchFingerprint: 'v1:b',
					}),
				);
			mockedApi.getGitWorkingTreeFingerprint.mockReturnValueOnce(staleFingerprint.promise);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project-a',
				repoRoot: '/repo',
				worktreePath: '/project-a',
				label: 'a',
				source: 'worktree',
			});
			const staleCheck = wb.checkFreshness({ executorId: 'local', projectPath: '/project-a' });
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project-b',
				repoRoot: '/repo',
				worktreePath: '/project-b',
				label: 'b',
				source: 'worktree',
			});

			staleFingerprint.resolve({
				status: 'ready',
				project: '/project-a',
				fingerprintVersion: 1,
				fingerprint: 'v1:stale-response',
				changedPathCount: 1,
			});
			await staleCheck;

			expect(wb.target?.projectPath).toBe('/project-b');
			expect(wb.loadedWorkbenchFingerprint).toBe('v1:b');
			expect(wb.latestWorkbenchFingerprint).toBe('v1:b');
			expect(wb.isExternallyStale).toBe(false);
		});

		it('does not run freshness polling while a local hunk stage mutation is reconciling', async () => {
			const stageResult = deferred<Awaited<ReturnType<typeof gitApi.gitStageHunk>>>();
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						workbenchFingerprint: 'v1:old',
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						workbenchFingerprint: 'v1:new',
					}),
				);
			mockedApi.gitStageHunk.mockReturnValueOnce(stageResult.promise);

			await wb.setTarget(makeTarget());
			mockedApi.getGitWorkingTreeFingerprint.mockClear();

			const stage = wb.staging.stageHunk(
				{ executorId: 'local', projectPath: '/project' },
				makeActionTarget(),
				0,
			);

			expect(wb.isReconcilingLocalGitMutation).toBe(true);
			await wb.checkFreshness({ executorId: 'local', projectPath: '/project' });
			expect(mockedApi.getGitWorkingTreeFingerprint).not.toHaveBeenCalled();

			stageResult.resolve({ success: true });
			await stage;

			expect(wb.loadedWorkbenchFingerprint).toBe('v1:new');
			expect(wb.isReconcilingLocalGitMutation).toBe(false);
			expect(wb.isExternallyStale).toBe(false);
		});

		it('ignores an in-flight freshness response after a local mutation begins', async () => {
			const freshness = deferred<Awaited<ReturnType<typeof gitApi.getGitWorkingTreeFingerprint>>>();
			const stageResult = deferred<Awaited<ReturnType<typeof gitApi.gitStageHunk>>>();
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						workbenchFingerprint: 'v1:old',
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						workbenchFingerprint: 'v1:changed',
					}),
				);
			mockedApi.getGitWorkingTreeFingerprint.mockReturnValueOnce(freshness.promise);
			mockedApi.gitStageHunk.mockReturnValueOnce(stageResult.promise);

			await wb.setTarget(makeTarget());
			const freshnessCheck = wb.checkFreshness({ executorId: 'local', projectPath: '/project' });
			const stage = wb.staging.stageHunk(
				{ executorId: 'local', projectPath: '/project' },
				makeActionTarget(),
				0,
			);

			freshness.resolve(makeFingerprint('v1:changed'));
			await freshnessCheck;

			expect(wb.isExternallyStale).toBe(false);

			stageResult.resolve({ success: true });
			await stage;

			expect(wb.loadedWorkbenchFingerprint).toBe('v1:changed');
			expect(wb.isExternallyStale).toBe(false);
		});

		it('suppresses body fingerprint mismatch while a local mutation is reconciling', async () => {
			const bodyLoad = deferred<Awaited<ReturnType<typeof review.getGitReviewFileBodies>>>();
			const stageResult = deferred<Awaited<ReturnType<typeof gitApi.gitStageHunk>>>();
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						firstBodyCandidates: ['a.ts'],
						workbenchFingerprint: 'v1:old',
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						workbenchFingerprint: 'v1:new',
					}),
				);
			review.getGitReviewFileBodies.mockReturnValueOnce(bodyLoad.promise);
			mockedApi.gitStageHunk.mockReturnValueOnce(stageResult.promise);

			await wb.setTarget(makeTarget());
			const stage = wb.staging.stageHunk(
				{ executorId: 'local', projectPath: '/project' },
				makeActionTarget(),
				0,
			);

			bodyLoad.resolve({
				status: 'ready',
				documentId: 'doc',
				files: { 'a.ts': makeReviewBody('a.ts', 'changed', 'fingerprint:new') },
				errors: {},
				deferredFiles: [],
			});
			await Promise.resolve();

			expect(wb.isExternallyStale).toBe(false);

			stageResult.resolve({ success: true });
			await stage;

			expect(wb.isExternallyStale).toBe(false);
		});

		it('keeps body fingerprint mismatch as a stale signal outside local mutations', async () => {
			const bodyLoad = deferred<Awaited<ReturnType<typeof review.getGitReviewFileBodies>>>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
				makeWorkbenchSnapshot({
					firstBodyCandidates: ['a.ts'],
					workbenchFingerprint: 'v1:old',
				}),
			);
			review.getGitReviewFileBodies.mockReturnValueOnce(bodyLoad.promise);

			await wb.setTarget(makeTarget());
			bodyLoad.resolve({
				status: 'ready',
				documentId: 'doc',
				files: { 'a.ts': makeReviewBody('a.ts', 'changed', 'fingerprint:new') },
				errors: {},
				deferredFiles: [],
			});

			await vi.waitFor(() => expect(wb.isExternallyStale).toBe(true));
		});

		it('runs one freshness check when a local mutation ends without a snapshot', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
				makeWorkbenchSnapshot({
					workbenchFingerprint: 'v1:old',
				}),
			);
			mockedApi.getGitWorkingTreeFingerprint.mockResolvedValueOnce(makeFingerprint('v1:changed'));

			await wb.setTarget(makeTarget());

			await wb.runLocalGitMutation(
				{ executorId: 'local', projectPath: '/project' },
				async () => true,
			);

			await vi.waitFor(() => {
				expect(mockedApi.getGitWorkingTreeFingerprint).toHaveBeenCalledWith(
					expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});
			await vi.waitFor(() => expect(wb.isExternallyStale).toBe(true));
		});

		it('clears local mutation reconciliation state when the target resets', async () => {
			const mutation = deferred<boolean>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
				makeWorkbenchSnapshot({
					workbenchFingerprint: 'v1:old',
				}),
			);

			await wb.setTarget(makeTarget());
			const pending = wb.runLocalGitMutation(
				{ executorId: 'local', projectPath: '/project' },
				() => mutation.promise,
			);

			expect(wb.isReconcilingLocalGitMutation).toBe(true);

			await wb.setTarget(null);

			expect(wb.isReconcilingLocalGitMutation).toBe(false);

			mutation.resolve(true);
			await pending;
			expect(wb.isReconcilingLocalGitMutation).toBe(false);
		});

		it('refreshes stale workbench data while preserving the selected file', async () => {
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root: [makeTreeFile('a.ts')],
						workbenchFingerprint: 'v1:old',
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root: [makeTreeFile('a.ts')],
						workbenchFingerprint: 'v1:new',
					}),
				);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			wb.markExternallyStale();
			mockedApi.getGitWorkbenchSnapshot.mockClear();

			await wb.refreshStaleWorkbench();

			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				'unstaged',
				5,
				expect.objectContaining({
					selectedFile: 'a.ts',
					bodyCandidateCount: 3,
				}),
			);
			expect(wb.loadedWorkbenchFingerprint).toBe('v1:new');
			expect(wb.isExternallyStale).toBe(false);
		});

		it('surfaces unexpected snapshot load failures', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockRejectedValue(new Error('network error'));

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(wb.files.tree).toEqual([]);
			expect(wb.lastError).toContain('network error');
			expect(wb.repositoryError).toBeNull();
			expect(wb.isInitialLoadPending).toBe(false);
		});

		it('keeps loaded workbench state when a refresh fails', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					selectedFile: 'a.ts',
					workbenchFingerprint: 'v1:loaded',
				}),
			);

			await wb.setTarget(makeTarget());
			const loadedSummary = wb.review.summary;
			mockedApi.getGitWorkbenchSnapshot.mockRejectedValueOnce(new Error('network error'));

			await wb.refresh({ reason: 'manual' });

			expect(wb.files.filePaths).toEqual(['a.ts']);
			expect(wb.files.selectedFile).toBe('a.ts');
			expect(wb.review.summary).toBe(loadedSummary);
			expect(wb.loadedWorkbenchFingerprint).toBe('v1:loaded');
			expect(wb.isExternallyStale).toBe(true);
			expect(wb.lastError).toContain('network error');
		});
	});

	describe('virtual review document', () => {
		it('loads visible file bodies with the active tab and document id', async () => {
			review.getGitReviewFileBodies.mockResolvedValue({
				status: 'ready',
				documentId: 'doc',
				files: { 'a.ts': makeReviewBody('a.ts', 'loaded') },
				errors: {},
				deferredFiles: [],
			});
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts']),
				}),
			);
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			await vi.waitFor(() => {
				expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalled();
			});

			wb.review.requestBodies('/project', ['a.ts']);

			await vi.waitFor(() => {
				expect(review.getGitReviewFileBodies).toHaveBeenCalledWith(
					expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
					{ executorId: 'local', instanceId: 'test-instance', documentId: 'doc' },
					['a.ts'],
					'unstaged',
					5,
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});
			await vi.waitFor(() => {
				expect(
					wb.review.rowSource
						.rowsInRange(0, wb.review.rowSource.rowCount)
						.some((row) => row.kind === 'unified-row'),
				).toBe(true);
			});
		});

		it('loads newly visible files after the active visible request without waiting for prefetch', async () => {
			const paths = Array.from({ length: 9 }, (_, index) => `file-${index}.ts`);
			const firstBodyCandidates = paths.slice(0, 8);
			const firstVisible = deferred<ReturnType<typeof makeReviewBodies>>();
			const prefetch = deferred<ReturnType<typeof makeReviewBodies>>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: paths.map((path) => makeTreeFile(path)),
					summary: makeReviewSummary(paths),
					selectedFile: paths[0],
					firstBodyCandidates,
				}),
			);
			review.getGitReviewFileBodies
				.mockReturnValueOnce(firstVisible.promise)
				.mockReturnValueOnce(prefetch.promise)
				.mockResolvedValueOnce(makeReviewBodies([paths[8]]));

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2));
			expect(review.getGitReviewFileBodies.mock.calls[0]?.[2]).toEqual([paths[0]]);
			expect(review.getGitReviewFileBodies.mock.calls[0]?.[5]?.purpose).toBe('visible');
			expect(review.getGitReviewFileBodies.mock.calls[1]?.[5]?.purpose).toBe('prefetch');
			const firstSignal = review.getGitReviewFileBodies.mock.calls[0]?.[5]?.signal;
			wb.handleReviewBodyDemand({
				kind: 'viewport',
				documentId: 'doc',
				filePaths: [paths[8]],
			});

			expect(firstSignal?.aborted).toBe(false);
			expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2);
			firstVisible.resolve(makeReviewBodies([paths[0]]));
			await vi.waitFor(() => {
				expect(wb.review.fileBodies[paths[8]]?.bodyState).toBe('loaded');
				expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(3);
			});
			expect(review.getGitReviewFileBodies.mock.calls[2]?.[2]).toEqual([paths[8]]);
			prefetch.resolve(makeReviewBodies(firstBodyCandidates.slice(1)));
		});

		it('rejects stale viewport demand and deduplicates the current visible range', async () => {
			const pending = deferred<ReturnType<typeof makeReviewBodies>>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('initial.ts'), makeTreeFile('visible.ts')],
					summary: makeReviewSummary(['initial.ts', 'visible.ts'], {
						documentId: 'current-doc',
					}),
					firstBodyCandidates: [],
				}),
			);
			review.getGitReviewFileBodies.mockResolvedValueOnce({
				...makeReviewBodies(['initial.ts']),
				documentId: 'current-doc',
			});
			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(wb.review.fileBodies['initial.ts']).toBeTruthy());
			review.getGitReviewFileBodies.mockClear();
			review.getGitReviewFileBodies.mockReturnValue(pending.promise);

			wb.handleReviewBodyDemand({
				kind: 'viewport',
				documentId: 'old-doc',
				filePaths: ['visible.ts'],
			});
			expect(review.getGitReviewFileBodies).not.toHaveBeenCalled();

			const demand = {
				kind: 'viewport',
				documentId: 'current-doc',
				filePaths: ['visible.ts'],
			} as const;
			wb.handleReviewBodyDemand(demand);
			wb.handleReviewBodyDemand({ ...demand, filePaths: [...demand.filePaths] });

			expect(review.getGitReviewFileBodies).toHaveBeenCalledOnce();
			expect(review.getGitReviewFileBodies).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				{ executorId: 'local', instanceId: 'test-instance', documentId: 'current-doc' },
				['visible.ts'],
				'unstaged',
				5,
				expect.objectContaining({ purpose: 'visible' }),
			);
			expect(wb.review.getDemandDebugSnapshot().schedulerPendingByPath).toEqual({
				'visible.ts': true,
			});
			pending.resolve({
				...makeReviewBodies(['visible.ts']),
				documentId: 'current-doc',
			});
		});

		it('retries a transient body error after a same-fingerprint summary refresh', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts']),
					firstBodyCandidates: ['a.ts'],
				}),
			);
			review.getGitReviewFileBodies
				.mockResolvedValueOnce({
					status: 'ready',
					documentId: 'doc',
					files: { 'a.ts': makeReviewErrorBody() },
					errors: { 'a.ts': 'Transient diff failure' },
					deferredFiles: [],
				})
				.mockResolvedValueOnce(makeReviewBodies(['a.ts']));

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(wb.review.fileBodies['a.ts']?.bodyState).toBe('error'));

			wb.review.applySummary(makeReviewSummary(['a.ts']));
			wb.review.requestBodies('/project', ['a.ts']);

			await vi.waitFor(() => expect(wb.review.fileBodies['a.ts']?.bodyState).toBe('loaded'));
			expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2);
		});

		it('retries a transient body error when the file is focused again', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts']),
					firstBodyCandidates: ['a.ts'],
				}),
			);
			review.getGitReviewFileBodies
				.mockResolvedValueOnce({
					status: 'ready',
					documentId: 'doc',
					files: { 'a.ts': makeReviewErrorBody() },
					errors: { 'a.ts': 'Transient diff failure' },
					deferredFiles: [],
				})
				.mockResolvedValueOnce(makeReviewBodies(['a.ts']));

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(wb.review.fileBodies['a.ts']?.bodyState).toBe('error'));

			wb.review.focusFile('/project', 'a.ts');

			await vi.waitFor(() => expect(wb.review.fileBodies['a.ts']?.bodyState).toBe('loaded'));
			expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2);
		});

		it('keeps the selected body when a speculative body consumes the aggregate budget first', async () => {
			const paths = ['selected.ts', 'prefetch.ts'];
			const visible = deferred<ReturnType<typeof makeReviewBodies>>();
			const prefetch = deferred<ReturnType<typeof makeReviewBodies>>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: paths.map((path) => makeTreeFile(path)),
					summary: makeReviewSummary(paths, {
						limits: {
							...makeReviewSummary(paths).limits,
							maxLoadedRows: 2,
						},
					}),
					selectedFile: paths[0],
					firstBodyCandidates: paths,
				}),
			);
			review.getGitReviewFileBodies
				.mockReturnValueOnce(visible.promise)
				.mockReturnValueOnce(prefetch.promise);

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2));
			prefetch.resolve(makeReviewBodies([paths[1]]));
			await vi.waitFor(() => expect(wb.review.fileBodies[paths[1]]?.bodyState).toBe('loaded'));

			visible.resolve(makeReviewBodies([paths[0]]));

			await vi.waitFor(() => expect(wb.review.fileBodies[paths[0]]?.bodyState).toBe('loaded'));
			expect(wb.review.fileBodies[paths[1]]).toBeUndefined();
			expect(wb.review.aggregateLimit).toBeNull();
		});

		it('applies a demanded body after stopping an over-budget prefetch response', async () => {
			const paths = ['initial.ts', 'blocked.ts', 'visible.ts'];
			const prefetch = deferred<ReturnType<typeof makeReviewBodies>>();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: paths.map((path) => makeTreeFile(path)),
					summary: makeReviewSummary(paths, {
						limits: {
							...makeReviewSummary(paths).limits,
							maxLoadedRows: 2,
						},
					}),
					selectedFile: paths[0],
					firstBodyCandidates: paths,
				}),
			);
			review.getGitReviewFileBodies.mockImplementation(
				async (_target, _document, files, _tab, _context, options) =>
					options?.purpose === 'prefetch' ? prefetch.promise : makeReviewBodies(files),
			);

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(wb.review.fileBodies[paths[0]]?.bodyState).toBe('loaded'));
			wb.handleReviewBodyDemand({
				kind: 'viewport',
				documentId: 'doc',
				filePaths: [paths[2]],
			});
			prefetch.resolve(makeReviewBodies(paths.slice(1)));

			await vi.waitFor(() => expect(wb.review.fileBodies[paths[2]]?.bodyState).toBe('loaded'));
			expect(wb.review.fileBodies[paths[0]]).toBeUndefined();
			expect(wb.review.fileBodies[paths[1]]).toBeUndefined();
			expect(wb.review.aggregateLimit).toBeNull();
		});

		it('continues server-deferred bodies without imposing a collection limit', async () => {
			const paths = ['a.ts', 'b.ts', 'c.ts'];
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: paths.map((path) => makeTreeFile(path)),
					summary: makeReviewSummary(paths),
					selectedFile: paths[0],
					firstBodyCandidates: paths,
				}),
			);
			review.getGitReviewFileBodies.mockImplementation(
				async (_project, _documentId, requestedPaths) => {
					if (requestedPaths.length === 1) return makeReviewBodies(requestedPaths);
					return {
						...makeReviewBodies(requestedPaths.slice(0, 1)),
						deferredFiles: requestedPaths.slice(1),
					};
				},
			);

			await wb.setTarget(makeTarget());
			await vi.waitFor(() => expect(wb.review.fileBodies['c.ts']?.bodyState).toBe('loaded'));
			expect(wb.review.fileBodies['a.ts']?.bodyState).toBe('loaded');
			expect(wb.review.fileBodies['b.ts']?.bodyState).toBe('loaded');
			expect(wb.review.aggregateLimit).toBeNull();
			expect(review.getGitReviewFileBodies.mock.calls.map(([, , files]) => files)).toEqual([
				['a.ts'],
				['b.ts', 'c.ts'],
				['c.ts'],
			]);
		});

		it('refreshes an expired workbench document once without retrying indefinitely', async () => {
			const first = makeWorkbenchSnapshot({
				root: [makeTreeFile('a.ts')],
				summary: makeReviewSummary(['a.ts'], { documentId: 'expired-workbench-doc' }),
				firstBodyCandidates: ['a.ts'],
			});
			const recovered = makeWorkbenchSnapshot({
				root: [makeTreeFile('a.ts')],
				summary: makeReviewSummary(['a.ts'], { documentId: 'recovered-workbench-doc' }),
				firstBodyCandidates: ['a.ts'],
			});
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(first)
				.mockResolvedValueOnce(recovered);
			review.getGitReviewFileBodies.mockImplementation(async (_project, document) => ({
				status: 'document-expired',
				documentId: document.documentId,
				message: 'This workbench review expired.',
			}));

			await wb.setTarget(makeTarget());

			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2));
			await vi.waitFor(() => expect(review.getGitReviewFileBodies).toHaveBeenCalledTimes(2));
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2);
			expect(wb.isExternallyStale).toBe(true);
		});

		it('ignores aborted body loads after tab changes', async () => {
			const staleBodyLoad = deferred<Awaited<ReturnType<typeof review.getGitReviewFileBodies>>>();
			const root = [
				{
					...makeTreeFile('a.ts'),
					staged: true,
					stagedFacet: {
						status: 'M' as const,
						changeKind: 'modified' as const,
						stats: { additions: 1, deletions: 0 },
					},
				},
			];
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root,
						summary: makeReviewSummary(['a.ts'], { documentId: 'working-doc', mode: 'working' }),
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root,
						summary: makeReviewSummary(['a.ts'], { documentId: 'staged-doc', mode: 'staged' }),
					}),
				);
			review.getGitReviewFileBodies
				.mockReturnValueOnce(staleBodyLoad.promise)
				.mockResolvedValueOnce({
					status: 'ready',
					documentId: 'staged-doc',
					files: { 'a.ts': makeReviewBody('a.ts', 'new') },
					errors: {},
					deferredFiles: [],
				});
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(1));
			wb.review.requestBodies('/project', ['a.ts']);
			wb.setActiveTab('staged');
			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2));
			wb.review.requestBodies('/project', ['a.ts']);

			const abortError = new Error('aborted');
			abortError.name = 'AbortError';
			staleBodyLoad.reject(abortError);

			await vi.waitFor(() => {
				expect(
					wb.review.rowSource
						.rowsInRange(0, wb.review.rowSource.rowCount)
						.some((row) => row.kind === 'unified-row' && row.view.text === 'new'),
				).toBe(true);
			});
			expect(
				wb.review.rowSource
					.rowsInRange(0, wb.review.rowSource.rowCount)
					.some((row) => row.kind === 'unified-row' && row.view.text === 'old'),
			).toBe(false);
		});

		it('does not preload file bodies when tree visibility changes', () => {
			wb.files.applyTree(
				Array.from({ length: 25 }, (_, index) => makeTreeFile(`file-${index}.ts`)) as any,
			);

			expect(wb.files.visibleFilePaths).toHaveLength(25);
			expect(review.getGitReviewFileBodies).not.toHaveBeenCalled();
		});

		it('setContextLines clears loaded rows and requests a new snapshot', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts']),
				}),
			);
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(1));
			wb.review.requestBodies('/project', ['a.ts']);
			await vi.waitFor(() => expect(review.getGitReviewFileBodies).toHaveBeenCalled());

			wb.setContextLines(10);

			expect(wb.review.contextLines).toBe(10);
			expect(
				wb.review.rowSource
					.rowsInRange(0, wb.review.rowSource.rowCount)
					.some((row) => row.kind === 'unified-row'),
			).toBe(false);
			await vi.waitFor(() => expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2));
		});
	});

	describe('line selection', () => {
		it('toggles line selection', () => {
			const key = makeLineSelectionKey('a.ts', 'unstaged', 'before', 0);
			wb.selection.toggleLineSelection(key, makeActionTarget());

			expect(wb.selection.selectedLineKeys.has(key)).toBe(true);
			expect(wb.selection.hasSelection).toBe(true);

			wb.selection.toggleLineSelection(key, makeActionTarget());

			expect(wb.selection.selectedLineKeys.has(key)).toBe(false);
			expect(wb.selection.hasSelection).toBe(false);
		});

		it('selects line range', () => {
			const first = makeLineSelectionKey('a.ts', 'unstaged', 'before', 0);
			const second = makeLineSelectionKey('a.ts', 'unstaged', 'after', 1);
			const third = makeLineSelectionKey('a.ts', 'unstaged', 'before', 2);
			const fourth = makeLineSelectionKey('a.ts', 'unstaged', 'after', 3);
			const allKeys = [first, second, third, fourth];

			wb.selection.selectLineRange(first, third, allKeys, makeActionTarget());

			expect(wb.selection.selectedLineKeys.size).toBe(3);
			expect(wb.selection.selectedLineKeys.has(first)).toBe(true);
			expect(wb.selection.selectedLineKeys.has(second)).toBe(true);
			expect(wb.selection.selectedLineKeys.has(third)).toBe(true);
		});

		it('clears selection', () => {
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'before', 0),
				makeActionTarget(),
			);
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'after', 1),
				makeActionTarget(),
			);

			wb.selection.clearSelection();

			expect(wb.selection.hasSelection).toBe(false);
		});
	});

	describe('staging', () => {
		it('stages selected lines and refreshes', async () => {
			mockedApi.gitStageSelection.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			wb.files.selectedFile = 'a.ts';
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'before', 0),
				makeActionTarget(),
			);
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'after', 1),
				makeActionTarget(),
			);
			mockedApi.getGitWorkbenchSnapshot.mockClear();

			const result = await wb.staging.stageSelectedLines({
				executorId: 'local',
				projectPath: '/project',
			});

			expect(result).toBe(true);
			expect(wb.selection.selectedLineKeys.size).toBe(0);
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalled();
		});

		it('blocks diff-coordinate staging while the workbench is stale', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot());
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			wb.markExternallyStale();

			const result = await wb.staging.stageHunk(
				{ executorId: 'local', projectPath: '/project' },
				{
					proof: {
						document: { executorId: 'local', instanceId: 'test-instance', documentId: 'doc' },
						bodyFingerprint: 'fingerprint:a.ts',
						patchDigest: 'a'.repeat(64),
					},
					filePath: 'a.ts',
					tab: 'unstaged',
					mode: 'stage',
					contextLines: 5,
				},
				0,
			);

			expect(result).toBe(false);
			expect(mockedApi.gitStageHunk).not.toHaveBeenCalled();
			expect(wb.lastError).toBe('Refresh the Git workbench before modifying changes.');
		});

		it('stages entire file for untracked files', async () => {
			mockedApi.gitStagePaths.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));
			await wb.setTarget(makeTarget());

			const result = await wb.staging.stageFile(
				{ executorId: 'local', projectPath: '/project' },
				'new-file.ts',
			);

			expect(result).toBe(true);
			expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				['new-file.ts'],
				'stage',
			);
		});

		it('advances selection after staging the selected file out of the active tab', async () => {
			mockedApi.gitStagePaths.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root: [
							{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
							{ path: 'b.ts', name: 'b.ts', kind: 'file', staged: false, hasUnstaged: true },
						] as GitTreeNode[],
						summary: makeReviewSummary(['a.ts', 'b.ts']),
					}),
				)
				.mockResolvedValueOnce(
					makeWorkbenchSnapshot({
						root: [
							{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: true, hasUnstaged: false },
							{ path: 'b.ts', name: 'b.ts', kind: 'file', staged: false, hasUnstaged: true },
						] as GitTreeNode[],
						summary: makeReviewSummary(['b.ts']),
					}),
				);
			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});
			expect(wb.files.selectedFile).toBe('a.ts');

			const result = await wb.staging.stageFile(
				{ executorId: 'local', projectPath: '/project' },
				'a.ts',
			);

			expect(result).toBe(true);
			expect(wb.files.selectedFile).toBe('b.ts');
			expect(review.getGitReviewFileBodies).toHaveBeenCalledWith(
				expect.anything(),
				expect.anything(),
				['b.ts'],
				expect.anything(),
				expect.anything(),
				expect.anything(),
			);
		});

		it('unstages entire file', async () => {
			mockedApi.gitStagePaths.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));
			await wb.setTarget(makeTarget());

			const result = await wb.staging.unstageFile(
				{ executorId: 'local', projectPath: '/project' },
				'a.ts',
			);

			expect(result).toBe(true);
			expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				['a.ts'],
				'unstage',
			);
		});

		it('stages an entire directory with one path batch', async () => {
			mockedApi.gitStagePaths.mockResolvedValue({ success: true });
			await wb.setTarget(makeTarget('/project'));
			mockedApi.getGitWorkbenchSnapshot.mockClear();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));

			const result = await wb.staging.stageDirectory(
				{ executorId: 'local', projectPath: '/project' },
				'src',
			);

			expect(result).toBe(true);
			expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				['src'],
				'stage',
			);
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
		});

		it('unstages an entire directory with one path batch', async () => {
			mockedApi.gitStagePaths.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));
			await wb.setTarget(makeTarget());

			const result = await wb.staging.unstageDirectory(
				{ executorId: 'local', projectPath: '/project' },
				'src',
			);

			expect(result).toBe(true);
			expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				['src'],
				'unstage',
			);
		});

		it('refreshes once after discarding a tracked file', async () => {
			mockedApi.gitDiscard.mockResolvedValue({ success: true });
			await wb.setTarget(makeTarget('/project'));
			mockedApi.getGitWorkbenchSnapshot.mockClear();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(makeWorkbenchSnapshot({ root: [] }));
			wb.staging.requestDiscard('a.ts');

			const result = await wb.staging.confirmDiscard({
				executorId: 'local',
				projectPath: '/project',
			});

			expect(result).toBe(true);
			expect(mockedApi.gitDiscard).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				'a.ts',
			);
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
		});

		it('retires a discard confirmation before refreshing replacement content', async () => {
			await wb.setTarget(makeTarget('/project'));
			wb.staging.requestDiscard('a.ts');
			expect(wb.staging.pendingDiscardFile).toBe('a.ts');
			wb.suspend();
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [
						{
							path: 'a.ts',
							name: 'a.ts',
							kind: 'file',
							changeKind: 'untracked',
							staged: false,
							hasUnstaged: true,
						},
					],
				}),
			);
			await wb.refresh({ reason: 'git-action' });

			await expect(
				wb.staging.confirmDiscard({ executorId: 'local', projectPath: '/project' }),
			).resolves.toBe(false);
			expect(wb.staging.pendingDiscardFile).toBeNull();
			expect(mockedApi.gitDiscard).not.toHaveBeenCalled();
			expect(mockedApi.gitDeleteUntracked).not.toHaveBeenCalled();
		});
	});

	describe('initial commit workflow', () => {
		it('creates initial commit', async () => {
			await wb.setTarget(makeTarget('/project'));
			wb.files.hasCommits = false;
			mockedApi.gitInitialCommit.mockResolvedValue({ success: true });
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({ root: [], hasCommits: true }),
			);

			const result = await wb.initialCommit.create({
				executorId: 'local',
				projectPath: '/project',
			});

			expect(result).toBe(true);
			expect(wb.files.hasCommits).toBe(true);
		});
	});

	describe('derived getters', () => {
		it('stagedFiles collects staged file paths', () => {
			wb.files.applyTree([
				{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: true, hasUnstaged: false },
				{ path: 'b.ts', name: 'b.ts', kind: 'file', staged: false, hasUnstaged: true },
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: true,
					hasUnstaged: false,
					children: [
						{ path: 'src/c.ts', name: 'c.ts', kind: 'file', staged: true, hasUnstaged: false },
					],
				},
			] as any);

			expect(wb.files.stagedFiles).toEqual(['a.ts', 'src/c.ts']);
		});

		it('filteredTree filters by search query', () => {
			wb.files.applyTree([
				{ path: 'auth.ts', name: 'auth.ts', kind: 'file', staged: false, hasUnstaged: true },
				{ path: 'utils.ts', name: 'utils.ts', kind: 'file', staged: false, hasUnstaged: true },
			] as any);
			wb.files.treeSearchQuery = 'auth';

			expect(wb.files.filteredTree).toHaveLength(1);
			expect(wb.files.filteredTree[0].path).toBe('auth.ts');
		});

		it('shows generated files by default and hides them only when requested', () => {
			wb.files.applyTree([
				{
					path: 'src/generated/api.ts',
					name: 'api.ts',
					kind: 'file',
					staged: false,
					hasUnstaged: true,
					category: 'generated',
				},
				{
					path: 'src/app.ts',
					name: 'app.ts',
					kind: 'file',
					staged: false,
					hasUnstaged: true,
					category: 'normal',
				},
			] as any);

			expect(wb.files.hideGenerated).toBe(false);
			expect(wb.files.visibleFilePaths).toEqual(['src/generated/api.ts', 'src/app.ts']);

			wb.setHideGenerated(true);

			expect(wb.files.visibleFilePaths).toEqual(['src/app.ts']);
		});

		it('filters the file tree to the active tab when hiding opposite-tab files', () => {
			wb.files.applyTree([
				{
					path: 'staged-only.ts',
					name: 'staged-only.ts',
					kind: 'file',
					staged: true,
					hasUnstaged: false,
				},
				{
					path: 'unstaged-only.ts',
					name: 'unstaged-only.ts',
					kind: 'file',
					staged: false,
					hasUnstaged: true,
				},
				{
					path: 'mixed.ts',
					name: 'mixed.ts',
					kind: 'file',
					staged: true,
					hasUnstaged: true,
				},
				{
					path: 'untracked.ts',
					name: 'untracked.ts',
					kind: 'file',
					staged: false,
					hasUnstaged: false,
					changeKind: 'untracked',
				},
			] as any);

			expect(wb.files.hideOtherTabFiles).toBe(false);
			expect(wb.files.filteredTree.map((node) => node.path)).toEqual([
				'staged-only.ts',
				'unstaged-only.ts',
				'mixed.ts',
				'untracked.ts',
			]);

			wb.setHideOtherTabFiles(true);

			expect(wb.files.hideOtherTabFilesLabel).toBe('Hide staged');
			expect(wb.files.filteredTree.map((node) => node.path)).toEqual([
				'unstaged-only.ts',
				'mixed.ts',
				'untracked.ts',
			]);

			wb.setActiveTab('staged');

			expect(wb.files.hideOtherTabFilesLabel).toBe('Hide unstaged');
			expect(wb.files.filteredTree.map((node) => node.path)).toEqual([
				'staged-only.ts',
				'mixed.ts',
			]);
		});

		it('recomputes visible directory flags when hiding opposite-tab files', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: true,
					hasUnstaged: true,
					children: [
						{
							path: 'src/staged.ts',
							name: 'staged.ts',
							kind: 'file',
							staged: true,
							hasUnstaged: false,
						},
						{
							path: 'src/unstaged.ts',
							name: 'unstaged.ts',
							kind: 'file',
							staged: false,
							hasUnstaged: true,
						},
					],
				},
			] as any);

			wb.setHideOtherTabFiles(true);

			expect(wb.files.filteredTree[0]).toMatchObject({
				path: 'src',
				staged: false,
				hasUnstaged: true,
			});
			expect(wb.files.filteredTree[0].children?.map((node) => node.path)).toEqual([
				'src/unstaged.ts',
			]);

			wb.setActiveTab('staged');

			expect(wb.files.filteredTree[0]).toMatchObject({
				path: 'src',
				staged: true,
				hasUnstaged: false,
			});
			expect(wb.files.filteredTree[0].children?.map((node) => node.path)).toEqual([
				'src/staged.ts',
			]);
		});

		it('totalChangedFiles counts files recursively', () => {
			wb.files.applyTree([
				{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: false,
					hasUnstaged: true,
					children: [
						{ path: 'src/b.ts', name: 'b.ts', kind: 'file', staged: false, hasUnstaged: true },
						{ path: 'src/c.ts', name: 'c.ts', kind: 'file', staged: false, hasUnstaged: true },
					],
				},
			] as any);

			expect(wb.files.totalChangedFiles).toBe(3);
		});
	});

	describe('compact folders', () => {
		it('collapses single-child directory chains', () => {
			wb.files.applyTree([
				{
					path: 'a',
					name: 'a',
					kind: 'directory',
					staged: false,
					hasUnstaged: true,
					children: [
						{
							path: 'a/b',
							name: 'b',
							kind: 'directory',
							staged: false,
							hasUnstaged: true,
							children: [
								{
									path: 'a/b/c',
									name: 'c',
									kind: 'directory',
									staged: false,
									hasUnstaged: true,
									children: [
										{
											path: 'a/b/c/file.ts',
											name: 'file.ts',
											kind: 'file',
											staged: false,
											hasUnstaged: true,
										},
									],
								},
							],
						},
					],
				},
			] as any);

			const result = wb.files.filteredTree;
			expect(result).toHaveLength(1);
			expect(result[0].name).toBe('a/b/c');
			expect(result[0].path).toBe('a/b/c');
			expect(result[0].children).toHaveLength(1);
			expect(result[0].children![0].name).toBe('file.ts');
		});

		it('stops compacting when directory has multiple children', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: false,
					hasUnstaged: true,
					children: [
						{
							path: 'src/lib',
							name: 'lib',
							kind: 'directory',
							staged: false,
							hasUnstaged: true,
							children: [
								{
									path: 'src/lib/a.ts',
									name: 'a.ts',
									kind: 'file',
									staged: false,
									hasUnstaged: true,
								},
								{
									path: 'src/lib/b.ts',
									name: 'b.ts',
									kind: 'file',
									staged: false,
									hasUnstaged: true,
								},
							],
						},
					],
				},
			] as any);

			const result = wb.files.filteredTree;
			expect(result).toHaveLength(1);
			expect(result[0].name).toBe('src/lib');
			expect(result[0].children).toHaveLength(2);
		});

		it('does not compact directory with a single file child', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: false,
					hasUnstaged: true,
					children: [
						{
							path: 'src/index.ts',
							name: 'index.ts',
							kind: 'file',
							staged: false,
							hasUnstaged: true,
						},
					],
				},
			] as any);

			const result = wb.files.filteredTree;
			expect(result).toHaveLength(1);
			expect(result[0].name).toBe('src');
			expect(result[0].children).toHaveLength(1);
		});

		it('preserves staged/hasUnstaged flags through compaction', () => {
			wb.files.applyTree([
				{
					path: 'a',
					name: 'a',
					kind: 'directory',
					staged: true,
					hasUnstaged: false,
					children: [
						{
							path: 'a/b',
							name: 'b',
							kind: 'directory',
							staged: false,
							hasUnstaged: true,
							children: [
								{
									path: 'a/b/file.ts',
									name: 'file.ts',
									kind: 'file',
									staged: true,
									hasUnstaged: true,
								},
							],
						},
					],
				},
			] as any);

			const result = wb.files.filteredTree;
			expect(result[0].staged).toBe(true);
			expect(result[0].hasUnstaged).toBe(true);
		});
	});

	describe('review comments', () => {
		it('appends a comment to Chat and clears the inline composer on success', () => {
			wb.drafts.openCommentComposer('a.ts', 'after', 10);
			wb.drafts.setCommentBody('Needs refactoring');
			const append = vi.fn(() => 'appended' as const);

			const result = wb.drafts.appendComment(append, 'formatted comment');

			expect(result).toBe('appended');
			expect(append).toHaveBeenCalledWith('formatted comment');
			expect(wb.drafts.commentComposer.open).toBe(false);
			expect(wb.drafts.commentFeedback?.message).toContain('Added');
		});

		it('preserves the inline comment when no Chat draft is available', () => {
			wb.drafts.openCommentComposer('a.ts', 'before', 4);
			wb.drafts.setCommentBody('Keep this text');

			expect(wb.drafts.appendComment(undefined, 'formatted comment')).toBe('unavailable');
			expect(wb.drafts.commentComposer.body).toBe('Keep this text');
			expect(wb.drafts.commentError).toContain('Open a chat');
		});
	});

	describe('tree pane width', () => {
		it('defaults to 300px', () => {
			expect(wb.files.treePaneWidthPx).toBe(300);
		});

		it('clamps width to bounds [220, 560]', () => {
			wb.files.setTreePaneWidth(100);
			expect(wb.files.treePaneWidthPx).toBe(220);

			wb.files.setTreePaneWidth(1000);
			expect(wb.files.treePaneWidthPx).toBe(560);
		});

		it('rounds to integer', () => {
			wb.files.setTreePaneWidth(333.7);
			expect(wb.files.treePaneWidthPx).toBe(334);
		});

		it('persists to localStorage', () => {
			const spy = vi.spyOn(localStorage, 'setItem');
			wb.files.setTreePaneWidth(400);
			expect(spy).toHaveBeenCalledWith(LOCAL_STORAGE_KEYS.gitTreePaneWidthPx, '400');
		});

		it('loads from localStorage', () => {
			vi.spyOn(localStorage, 'getItem').mockReturnValue('350');
			wb.files.loadTreePaneWidth();
			expect(wb.files.treePaneWidthPx).toBe(350);
		});

		it('ignores invalid localStorage value', () => {
			vi.spyOn(localStorage, 'getItem').mockReturnValue('notanumber');
			wb.files.treePaneWidthPx = 300;
			wb.files.loadTreePaneWidth();
			expect(wb.files.treePaneWidthPx).toBe(300);
		});
	});

	describe('activeTab', () => {
		it('defaults to unstaged', () => {
			expect(wb.files.activeTab).toBe('unstaged');
		});

		it('setActiveTab switches tab and clears selection and the line composer', () => {
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'before', 0),
				makeActionTarget(),
			);
			wb.drafts.openCommentComposer('a.ts', 'after', 10);
			expect(wb.selection.hasSelection).toBe(true);
			expect(wb.drafts.commentComposer.open).toBe(true);

			wb.setActiveTab('staged');

			expect(wb.files.activeTab).toBe('staged');
			expect(wb.selection.hasSelection).toBe(false);
			expect(wb.drafts.commentComposer.open).toBe(false);
		});

		it('setActiveTab is no-op when same tab', () => {
			wb.selection.toggleLineSelection(
				makeLineSelectionKey('a.ts', 'unstaged', 'before', 0),
				makeActionTarget(),
			);
			wb.setActiveTab('unstaged');

			expect(wb.selection.hasSelection).toBe(true);
		});

		it('unstagedFileCount counts files with hasUnstaged or untracked', () => {
			wb.files.applyTree([
				{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
				{ path: 'b.ts', name: 'b.ts', kind: 'file', staged: true, hasUnstaged: false },
				{
					path: 'c.ts',
					name: 'c.ts',
					kind: 'file',
					staged: false,
					hasUnstaged: false,
					changeKind: 'untracked',
				},
			] as any);

			expect(wb.files.unstagedFileCount()).toBe(2);
		});

		it('stagedFileCount counts files with staged flag', () => {
			wb.files.applyTree([
				{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: true, hasUnstaged: false },
				{ path: 'b.ts', name: 'b.ts', kind: 'file', staged: false, hasUnstaged: true },
				{ path: 'c.ts', name: 'c.ts', kind: 'file', staged: true, hasUnstaged: true },
			] as any);

			expect(wb.files.stagedFileCount()).toBe(2);
		});
	});

	describe('tree selection scroll targets', () => {
		it('finds the first visible file for a selected directory in unstaged tab', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: false,
					hasUnstaged: true,
					children: [
						{ path: 'src/a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
						{ path: 'src/b.ts', name: 'b.ts', kind: 'file', staged: true, hasUnstaged: false },
					],
				},
				{ path: 'README.md', name: 'README.md', kind: 'file', staged: false, hasUnstaged: true },
			] as any);
			wb.setActiveTab('unstaged');

			expect(wb.files.firstVisibleFileInDirectory('src')).toBe('src/a.ts');
		});

		it('finds the first visible file for a selected directory in staged tab', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: true,
					hasUnstaged: true,
					children: [
						{ path: 'src/a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
						{ path: 'src/b.ts', name: 'b.ts', kind: 'file', staged: true, hasUnstaged: false },
					],
				},
			] as any);
			wb.setActiveTab('staged');

			expect(wb.files.firstVisibleFileInDirectory('src')).toBe('src/b.ts');
		});

		it('returns null when directory has no visible files for active tab', () => {
			wb.files.applyTree([
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: false,
					hasUnstaged: false,
					children: [
						{ path: 'src/a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: false },
					],
				},
			] as any);
			wb.setActiveTab('staged');

			expect(wb.files.firstVisibleFileInDirectory('src')).toBeNull();
		});

		it('creates unique scroll requests for repeated file selections', () => {
			wb.review.requestScrollToFile('src/a.ts');
			const first = wb.review.scrollRequest;
			wb.review.requestScrollToFile('src/a.ts');
			const second = wb.review.scrollRequest;

			expect(first?.filePath).toBe('src/a.ts');
			expect(second?.filePath).toBe('src/a.ts');
			expect(second?.token).toBeGreaterThan(first?.token ?? 0);
		});

		it('switches to staged tab when selecting a staged-only file', async () => {
			await wb.setTarget(makeTarget('/project'));
			const stagedTree = [
				{ path: 'staged.ts', name: 'staged.ts', kind: 'file', staged: true, hasUnstaged: false },
			] as any;
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({ root: stagedTree }),
			);
			wb.files.applyTree(stagedTree);
			wb.setActiveTab('unstaged');

			await wb.selectFile({ executorId: 'local', projectPath: '/project' }, 'staged.ts');

			expect(wb.files.activeTab).toBe('staged');
			expect(wb.files.selectedFile).toBe('staged.ts');
			expect(wb.review.scrollRequest?.filePath).toBe('staged.ts');
		});

		it('ignores a stale file selection after the target changes', async () => {
			await wb.setTarget(makeTarget('/project'));
			wb.files.applyTree([
				{ path: 'staged.ts', name: 'staged.ts', kind: 'file', staged: true, hasUnstaged: false },
			] as any);
			wb.setActiveTab('unstaged');
			const selectedBefore = wb.files.selectedFile;
			const scrollBefore = wb.review.scrollRequest;

			await wb.selectFile({ executorId: 'local', projectPath: '/previous-project' }, 'staged.ts');

			expect(wb.files.activeTab).toBe('unstaged');
			expect(wb.files.selectedFile).toBe(selectedBefore);
			expect(wb.review.scrollRequest).toBe(scrollBefore);
		});
	});

	describe('target refresh lifecycle', () => {
		it('selects the first file from the snapshot and starts selected body loading', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts']),
				}),
			);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(wb.files.selectedFile).toBe('a.ts');
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalled();
			await vi.waitFor(() => {
				expect(review.getGitReviewFileBodies).toHaveBeenCalledWith(
					expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
					{ executorId: 'local', instanceId: 'test-instance', documentId: 'doc' },
					['a.ts'],
					'unstaged',
					5,
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});
		});

		it('reloads when target discovery changes the canonical worktree identity', async () => {
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					project: '/repo/subdir',
					root: [makeTreeFile('a.ts')],
					summary: makeReviewSummary(['a.ts'], { project: '/repo/subdir' }),
				}),
			);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/repo/subdir',
				repoRoot: '/repo/subdir',
				worktreePath: '/repo/subdir',
				label: 'subdir',
				source: 'chat-project',
			});
			mockedApi.getGitWorkbenchSnapshot.mockClear();

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/repo/subdir',
				repoRoot: '/repo',
				worktreePath: '/repo',
				label: 'subdir',
				source: 'chat-project',
			});

			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
			expect(wb.target?.worktreePath).toBe('/repo');
			expect(wb.files.selectedFile).toBe('a.ts');
		});

		it('logs first-load timing when the workbench trace flag is enabled', async () => {
			const debugSpy = vi.spyOn(console, 'debug').mockImplementation(() => {});
			vi.spyOn(localStorage, 'getItem').mockImplementation((key) =>
				key === 'garcon.gitWorkbenchTrace' ? '1' : 'claude',
			);
			globalThis.dispatchEvent(
				new StorageEvent('storage', {
					key: 'garcon.gitWorkbenchTrace',
					storageArea: localStorage,
				}),
			);
			mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
				makeWorkbenchSnapshot({
					root: [makeTreeFile('a.ts')],
				}),
			);

			await wb.setTarget({
				executorId: 'local',
				projectPath: '/project',
				repoRoot: '/project',
				worktreePath: '/project',
				label: 'project',
				source: 'chat-project',
			});

			expect(debugSpy).toHaveBeenCalledWith(
				'git workbench load',
				expect.objectContaining({
					reason: 'mount',
					snapshotMs: expect.any(Number),
					firstRenderableMs: expect.any(Number),
				}),
			);
		});
	});

	describe('porcelain inspector', () => {
		it.each([12, 13])('labels a %i-line blame preview only when lines are omitted', async (count) => {
			mockedApi.getGitFileHistory.mockResolvedValue({ commits: [] });
			mockedApi.getGitBlame.mockImplementation(async (_project, _file, _ref, limit = 12) => {
				const lines = Array.from({ length: count }, (_, i) => ({
					line: i + 1,
					originalLine: i + 1,
					finalLine: i + 1,
					commit: 'head',
					author: 'A',
					authorMail: '',
					authorTime: '',
					summary: '',
					content: 'text',
				}));
				return { lines: lines.slice(0, limit), truncated: count >= limit };
			});
			wb.files.selectedFile = 'file.ts';
			wb.porcelain.setInspectorView('history');
			await wb.porcelain.loadCurrentView({ executorId: 'local', projectPath: '/project' });
			expect(wb.porcelain.blameLines).toHaveLength(12);
			expect(wb.porcelain.blameTruncated).toBe(count === 13);
		});

		it('aborts and ignores stale history loads when the selected file changes', async () => {
			const firstHistory = deferred<Awaited<ReturnType<typeof gitApi.getGitFileHistory>>>();
			const firstBlame = deferred<Awaited<ReturnType<typeof gitApi.getGitBlame>>>();
			const secondHistory = deferred<Awaited<ReturnType<typeof gitApi.getGitFileHistory>>>();
			const secondBlame = deferred<Awaited<ReturnType<typeof gitApi.getGitBlame>>>();
			const oldCommit = {
				hash: 'old',
				author: 'A',
				email: 'a@example.com',
				date: '2026-01-01',
				subject: 'old file',
			};
			const nextCommit = {
				hash: 'new',
				author: 'B',
				email: 'b@example.com',
				date: '2026-01-02',
				subject: 'new file',
			};
			const oldLine = {
				line: 1,
				originalLine: 1,
				finalLine: 1,
				commit: 'old',
				author: 'A',
				authorMail: 'a@example.com',
				authorTime: '2026-01-01T00:00:00.000Z',
				summary: 'old',
				content: 'old',
			};
			const nextLine = {
				...oldLine,
				commit: 'new',
				author: 'B',
				authorMail: 'b@example.com',
				summary: 'new',
				content: 'new',
			};
			mockedApi.getGitFileHistory
				.mockReturnValueOnce(firstHistory.promise)
				.mockReturnValueOnce(secondHistory.promise);
			mockedApi.getGitBlame
				.mockReturnValueOnce(firstBlame.promise)
				.mockReturnValueOnce(secondBlame.promise);

			wb.files.selectedFile = 'a.ts';
			wb.porcelain.setInspectorView('history');
			const firstLoad = wb.porcelain.loadCurrentView({
				executorId: 'local',
				projectPath: '/project',
			});
			const firstOptions = mockedApi.getGitFileHistory.mock.calls[0]?.[3] as RequestInit;

			wb.files.selectedFile = 'b.ts';
			const secondLoad = wb.porcelain.loadCurrentView({
				executorId: 'local',
				projectPath: '/project',
			});
			const secondOptions = mockedApi.getGitFileHistory.mock.calls[1]?.[3] as RequestInit;

			expect(firstOptions.signal).toBeInstanceOf(AbortSignal);
			expect(firstOptions.signal?.aborted).toBe(true);
			expect(secondOptions.signal).toBeInstanceOf(AbortSignal);
			expect(secondOptions.signal?.aborted).toBe(false);

			secondHistory.resolve({ commits: [nextCommit] });
			secondBlame.resolve({ lines: [nextLine], truncated: false });
			await secondLoad;

			firstHistory.resolve({ commits: [oldCommit] });
			firstBlame.resolve({ lines: [oldLine], truncated: false });
			await firstLoad;

			expect(wb.porcelain.fileHistory).toEqual([nextCommit]);
			expect(wb.porcelain.blameLines).toEqual([nextLine]);
			expect(wb.porcelain.isLoading).toBe(false);
		});
	});

	describe('reset', () => {
		it('clears all state including activeTab', () => {
			wb.files.applyTree([
				{ path: 'a.ts', name: 'a.ts', kind: 'file', staged: false, hasUnstaged: true },
			] as any);
			wb.files.selectedFile = 'a.ts';
			wb.setActiveTab('staged');

			wb.reset();

			expect(wb.files.tree).toEqual([]);
			expect(wb.files.selectedFile).toBeNull();
			expect(wb.files.hasCommits).toBe(true);
			expect(wb.lastError).toBeNull();
			expect(wb.files.activeTab).toBe('unstaged');
		});
	});
});
