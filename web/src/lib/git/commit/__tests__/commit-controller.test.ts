import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	CommitController,
	type CommitControllerDeps,
} from '$lib/git/commit/commit-controller.svelte.js';
import type {
	GitChangesTreeResult,
	GitTargetCandidate,
	GitTreeNode,
	GitWorkbenchSnapshotReady,
} from '$lib/api/git.js';
import { createGitSurfaceTestDeps } from '$lib/git/__tests__/git-surface-test-deps.js';
import { ApiError } from '$lib/api/client.js';

vi.mock('$lib/api/git.js', () => ({
	getGitTargetCandidates: vi.fn().mockResolvedValue({ targets: [] }),
	getGitRefs: vi.fn().mockResolvedValue({ refs: [] }),
	getGitWorkbenchSnapshot: vi.fn(),
	gitStagePaths: vi.fn(),
	gitCommitIndex: vi.fn(),
	generateCommitMessage: vi.fn(),
}));

const gitApi = await import('$lib/api/git.js');
const mockedApi = vi.mocked(gitApi);

function fileNode(path: string, overrides: Partial<GitTreeNode> = {}): GitTreeNode {
	const name = path.split('/').pop() ?? path;
	const staged = overrides.staged ?? false;
	const hasUnstaged = overrides.hasUnstaged ?? !staged;
	const changeKind = overrides.changeKind ?? (staged ? 'added' : 'modified');
	const stats = { additions: overrides.additions ?? 1, deletions: overrides.deletions ?? 0 };
	return {
		path,
		name,
		kind: 'file',
		indexStatus: staged ? 'A' : ' ',
		workTreeStatus: hasUnstaged ? 'M' : ' ',
		staged,
		hasUnstaged,
		changeKind,
		additions: stats.additions,
		deletions: stats.deletions,
		...(staged
			? {
					stagedFacet: {
						status: 'A',
						changeKind,
						stats,
						category: 'normal',
					},
				}
			: {}),
		...(hasUnstaged
			? {
					unstagedFacet: {
						status: changeKind === 'untracked' ? '?' : 'M',
						changeKind,
						stats,
						category: 'normal',
					},
				}
			: {}),
		...overrides,
	};
}

function directoryNode(
	path: string,
	children: GitTreeNode[],
	overrides: Partial<GitTreeNode> = {},
): GitTreeNode {
	const name = path.split('/').pop() ?? path;
	return {
		path,
		name,
		kind: 'directory',
		indexStatus: children.some((child) => child.staged) ? 'M' : ' ',
		workTreeStatus: children.some((child) => child.hasUnstaged) ? 'M' : ' ',
		staged: children.some((child) => child.staged),
		hasUnstaged: children.some((child) => child.hasUnstaged),
		additions: children.reduce((sum, child) => sum + (child.additions ?? 0), 0),
		deletions: children.reduce((sum, child) => sum + (child.deletions ?? 0), 0),
		children,
		...overrides,
	};
}

function snapshot(root: GitTreeNode[]): GitWorkbenchSnapshotReady {
	const tree: GitChangesTreeResult & { statsState: 'loaded' } = {
		root,
		hasCommits: true,
		statsState: 'loaded',
	};
	return {
		status: 'ready',
		project: '/project',
		target: {
			executorId: 'local',
			projectPath: '/project',
			repoRoot: '/project',
			worktreePath: '/project',
			label: 'project',
			branch: 'main',
			source: 'chat-project',
		},
		tree,
		reviewSummary: {
			document: { executorId: 'local', instanceId: 'test-instance', documentId: 'doc' },
			documentId: 'doc',
			project: '/project',
			mode: 'working',
			context: 0,
			files: [],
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
		},
		selectedFile: root[0]?.path ?? null,
		firstBodyCandidates: [],
		snapshotId: 'doc',
		workbenchFingerprint: 'v1:workbench',
	};
}

function targetCandidate(
	projectPath: string,
	overrides: Partial<GitTargetCandidate> = {},
): GitTargetCandidate {
	return {
		projectPath,
		repoRoot: '/repo',
		worktreePath: projectPath,
		label: projectPath.split('/').pop() ?? projectPath,
		branch: 'main',
		source: 'worktree',
		isCurrent: projectPath === '/project',
		isMissing: false,
		...overrides,
	};
}

function setProject(
	controller: CommitController,
	effectiveProjectKey: string,
	projectPath: string,
) {
	return controller.setProjectState({
		kind: 'available',
		project: {
			target: { kind: 'path', executorId: 'local', projectPath },
			chatId: effectiveProjectKey,
			effectiveProjectKey,
			projectPath,
		},
	});
}

function makeController(overrides: Partial<CommitControllerDeps> = {}) {
	return new CommitController({
		...createGitSurfaceTestDeps(),
		refreshSummary: vi.fn().mockResolvedValue(undefined),
		markProjectChanged: vi.fn(),
		...overrides,
	});
}

describe('CommitController', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(
			snapshot([
				fileNode('staged.ts', { staged: true, hasUnstaged: false }),
				fileNode('unstaged.ts', { staged: false, hasUnstaged: true }),
				fileNode('loose.ts', { staged: false, hasUnstaged: true, changeKind: 'untracked' }),
			]),
		);
		mockedApi.gitCommitIndex.mockResolvedValue({ success: true, output: 'commit abc123' });
		mockedApi.gitStagePaths.mockResolvedValue({ success: true });
		mockedApi.generateCommitMessage.mockResolvedValue({ message: 'test: commit' });
	});

	it.each(['success', 'failure'] as const)(
		'requires tree revalidation after recovery: %s',
		async (outcome) => {
			const controller = makeController();
			const project = {
				target: {
					kind: 'chat' as const,
					chatId: 'chat1',
					projectPath: '/project',
					executorId: 'worker',
				},
				executorId: 'worker',
				chatId: 'chat1',
				projectPath: '/project',
				effectiveProjectKey: '/project',
				executorContextKey: 'session1',
			};
			await controller.setProjectState({ kind: 'available', project });
			await controller.setPresentationVisible(true);
			controller.message = 'Retained draft';
			expect(controller.canCommit).toBe(true);
			await controller.setProjectState({
				kind: 'request-failed',
				context: project,
				message: 'Offline',
			});
			const replacement = Promise.withResolvers<GitWorkbenchSnapshotReady>();
			mockedApi.getGitWorkbenchSnapshot.mockReturnValueOnce(replacement.promise);
			const reads = mockedApi.getGitWorkbenchSnapshot.mock.calls.length;
			const recovery = controller.setProjectState({
				kind: 'available',
				project: { ...project, executorContextKey: 'session2' },
			});
			await vi.waitFor(() =>
				expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(reads + 1),
			);
			expect(controller.canCommit).toBe(false);
			controller.togglePath('unstaged.ts', true);
			controller.toggleDirectory('unstaged.ts', true);
			controller.includeUnstaged('staged.ts');
			await controller.generateMessage();
			expect(await controller.commit()).toBe(false);
			expect(mockedApi.gitStagePaths).not.toHaveBeenCalled();
			expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();
			expect(mockedApi.generateCommitMessage).not.toHaveBeenCalled();
			if (outcome === 'success')
				replacement.resolve(snapshot([fileNode('replacement.ts', { staged: true })]));
			else replacement.reject(new Error('Revalidation failed'));
			await recovery;
			expect(controller.canCommit).toBe(outcome === 'success');
			expect(controller.message).toBe('Retained draft');
			if (outcome === 'success') expect(controller.actualSelectedFiles).toEqual(['replacement.ts']);
			else expect(controller.lastError).toContain('Revalidation failed');
			controller.dispose();
		},
	);

	it('rejects generated text from an earlier serving session without clearing a newer generation', async () => {
		const controller = makeController();
		const project = {
			target: {
				kind: 'chat' as const,
				chatId: 'chat1',
				projectPath: '/project',
				executorId: 'worker',
			},
			executorId: 'worker',
			chatId: 'chat1',
			projectPath: '/project',
			effectiveProjectKey: '/project',
			executorContextKey: 'session1',
		};
		await controller.setProjectState({ kind: 'available', project });
		await controller.setPresentationVisible(true);
		controller.message = 'Retained draft';
		const oldMessage = Promise.withResolvers<{ message: string }>();
		const newMessage = Promise.withResolvers<{ message: string }>();
		mockedApi.generateCommitMessage
			.mockReturnValueOnce(oldMessage.promise)
			.mockReturnValueOnce(newMessage.promise);
		const oldGeneration = controller.generateMessage();
		await vi.waitFor(() => expect(mockedApi.generateCommitMessage).toHaveBeenCalledOnce());
		await controller.setProjectState({
			kind: 'available',
			project: { ...project, executorContextKey: 'session2' },
		});
		const newGeneration = controller.generateMessage();
		await vi.waitFor(() => expect(mockedApi.generateCommitMessage).toHaveBeenCalledTimes(2));
		oldMessage.resolve({ message: 'Obsolete message' });
		await oldGeneration;
		expect(controller.message).toBe('Retained draft');
		expect(controller.isGeneratingMessage).toBe(true);
		newMessage.resolve({ message: 'Current message' });
		await newGeneration;
		expect(controller.message).toBe('Current message');
		controller.dispose();
	});

	it('retains its project state and starts no work while project identity resolves', async () => {
		const controller = makeController();
		await controller.setProjectState({
			kind: 'available',
			project: {
				target: { kind: 'chat' as const, chatId: 'chat1', projectPath: '/project' },
				chatId: 'chat1',
				projectPath: '/project',
				effectiveProjectKey: '/canonical/project',
			},
		});
		await controller.setPresentationVisible(true);
		controller.message = 'Retained message';
		const treeReads = mockedApi.getGitWorkbenchSnapshot.mock.calls.length;

		await controller.setProjectState({
			kind: 'resolving',
			context: {
				target: { kind: 'chat' as const, chatId: 'draft', projectPath: '/project' },
				chatId: 'draft',
				projectPath: '/project',
			},
		});
		await controller.refreshTree();
		controller.togglePath('unstaged.ts', true);

		expect(controller.projectIdentityPending).toBe(true);
		expect(controller.projectPath).toBe('/project');
		expect(controller.effectiveProjectKey).toBe('/canonical/project');
		expect(controller.message).toBe('Retained message');
		expect(controller.canCommit).toBe(false);
		expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(treeReads);
		expect(mockedApi.gitStagePaths).not.toHaveBeenCalled();

		await controller.setProjectState({
			kind: 'available',
			project: {
				target: { kind: 'chat' as const, chatId: 'chat2', projectPath: '/project' },
				chatId: 'chat2',
				projectPath: '/project',
				effectiveProjectKey: '/canonical/project',
			},
		});
		expect(controller.projectIdentityPending).toBe(false);
		expect(controller.message).toBe('Retained message');
		expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(treeReads);
	});

	it('initializes checked state from staged files only', async () => {
		const controller = makeController();

		performance.clearMeasures('garcon.git-review.snapshot');
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		expect(performance.getEntriesByName('garcon.git-review.snapshot', 'measure')).toHaveLength(1);
		expect(controller.intentFor('staged.ts')?.desiredSelected).toBe(true);
		expect(controller.intentFor('unstaged.ts')?.desiredSelected).toBe(false);
		expect(controller.intentFor('loose.ts')?.desiredSelected).toBe(false);
		expect(controller.selectedFileCount).toBe(1);
	});

	it('shows tree loading immediately while opening', async () => {
		const summary = Promise.withResolvers<void>();
		const tree = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		mockedApi.getGitWorkbenchSnapshot.mockReturnValueOnce(tree.promise);
		const controller = makeController({
			refreshSummary: vi.fn().mockReturnValue(summary.promise),
		});

		await setProject(controller, '/project', '/project');
		const openPromise = controller.setPresentationVisible(true);

		expect(controller.isPresentationVisible).toBe(true);
		expect(controller.isLoadingTree).toBe(true);
		expect(mockedApi.getGitWorkbenchSnapshot).not.toHaveBeenCalled();

		summary.resolve(undefined);
		await vi.waitFor(() => {
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
		});
		expect(controller.isLoadingTree).toBe(true);

		tree.resolve(snapshot([fileNode('staged.ts', { staged: true, hasUnstaged: false })]));
		await openPromise;

		expect(controller.isLoadingTree).toBe(false);
	});

	it('waits for queued staging before committing', async () => {
		const stage = Promise.withResolvers<{ success: boolean }>();
		mockedApi.gitStagePaths.mockReturnValueOnce(stage.promise);
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([
					fileNode('staged.ts', { staged: true, hasUnstaged: false }),
					fileNode('unstaged.ts', { staged: false, hasUnstaged: true }),
				]),
			)
			.mockResolvedValue(
				snapshot([
					fileNode('staged.ts', { staged: true, hasUnstaged: false }),
					fileNode('unstaged.ts', { staged: true, hasUnstaged: false }),
				]),
			);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.togglePath('unstaged.ts', true);
		controller.message = 'test: commit';
		const commitPromise = controller.commit();

		expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			['unstaged.ts'],
			'stage',
		);
		expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();

		stage.resolve({ success: true });
		await commitPromise;

		expect(mockedApi.gitCommitIndex).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			'test: commit',
		);
		expect(controller.isPresentationVisible).toBe(true);
	});

	it.each(['commit', 'generate'])(
		'fences %s if a queued rename requires revalidation',
		async (action) => {
			const { getGitWorkbenchSnapshot: read, gitStagePaths: stage } = mockedApi;
			const tree = snapshot([
				fileNode('move', { staged: true, indexStatus: 'R' }),
				fileNode('other'),
			]);
			const refresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
			const first = Promise.withResolvers<{ success: boolean }>();
			stage.mockReturnValueOnce(first.promise);
			read.mockResolvedValueOnce(tree).mockReturnValueOnce(refresh.promise);
			const controller = makeController();
			await setProject(controller, '/project', '/project');
			await controller.setPresentationVisible(true);
			controller.message = 'keep';
			controller.togglePath('other', true);
			controller.togglePath('move', false);
			const pending = action === 'commit' ? controller.commit() : controller.generateMessage();
			expect(controller.preparingAction).toBe(action);
			first.resolve({ success: true });
			await pending;
			expect(stage).toHaveBeenCalledTimes(2);
			expect(controller.preparingAction).toBeNull();
			expect(controller.isRepositoryReady).toBe(false);
			expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();
			expect(mockedApi.generateCommitMessage).not.toHaveBeenCalled();
			refresh.resolve(tree);
			await vi.waitFor(() => expect(controller.isRepositoryReady).toBe(true));
		},
	);

	it('recovers after rejected unstage of an overlapping rename', async () => {
		const { getGitWorkbenchSnapshot: read, gitStagePaths: stage } = mockedApi;
		const tree = snapshot([
			fileNode('move', { staged: true, indexStatus: 'R' }),
			fileNode('other', { staged: true }),
		]);
		read.mockResolvedValue(tree);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		stage.mockRejectedValueOnce(new Error('overlap'));
		controller.message = 'keep';
		controller.togglePath('move', false);
		await expect(controller.waitForQueue()).resolves.toBe(false);
		await vi.waitFor(() => expect(controller.isRepositoryReady).toBe(true));
		expect(controller.canCommit).toBe(false);
		expect(controller.intentFor('move')?.error).toBe('overlap');
		read.mockResolvedValue(
			snapshot([fileNode('move'), fileNode('old'), fileNode('other', { staged: true })]),
		);
		controller.togglePath('move', false);
		await expect(controller.waitForQueue()).resolves.toBe(true);
		await vi.waitFor(() => expect(controller.canCommit).toBe(true));
		expect(controller.actualSelectedFiles).toEqual(['other']);
	});

	it('keeps the latest refresh active when an older snapshot settles first', async () => {
		const { getGitWorkbenchSnapshot: read, gitStagePaths: stage } = mockedApi;
		const tree = snapshot([fileNode('new', { staged: true }), fileNode('other', { staged: true })]);
		read.mockResolvedValue(tree);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		const first = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		const latest = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		read.mockReturnValueOnce(first.promise).mockReturnValueOnce(latest.promise);
		const earlier = controller.refreshTree();
		const later = controller.refreshTree();
		first.resolve(tree);
		await earlier;

		const unstage = Promise.withResolvers<{ success: boolean }>();
		stage.mockReturnValueOnce(unstage.promise);
		controller.togglePath('new', false);
		controller.togglePath('new', true);
		latest.resolve(snapshot([fileNode('new', { staged: true, indexStatus: 'R' })]));
		await later;
		unstage.resolve({ success: true });
		await controller.waitForQueue();
		expect(stage).toHaveBeenCalledExactlyOnceWith(expect.anything(), ['new'], 'unstage');
	});

	it.each(['rename', 'include edits', 'newly staged', 'stale refresh'])(
		'requires a fresh selection after unstaging a rename (%s)',
		async (scenario) => {
			const { getGitWorkbenchSnapshot: read, gitStagePaths: stage } = mockedApi;
			const path = 'src/new';
			const other = fileNode('other', { staged: true });
			const added = fileNode(path, { changeKind: 'untracked' });
			const edits = scenario === 'include edits';
			const renamed = { staged: true, indexStatus: 'R', changeKind: 'renamed' } as const;
			const initial =
				scenario === 'rename' || edits ? fileNode(path, { ...renamed, hasUnstaged: edits }) : added;
			const tree = snapshot([directoryNode('src', [initial]), other]);
			const refresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
			const unstage = Promise.withResolvers<{ success: boolean }>();
			read.mockResolvedValue(tree);
			const controller = makeController();
			await setProject(controller, '/project', '/project');
			await controller.setPresentationVisible(true);
			controller.message = 'Move file';

			if (edits) controller.includeUnstaged(path);
			if (scenario === 'newly staged') controller.togglePath(path, true);
			if (scenario === 'stale refresh') {
				const stale = Promise.withResolvers<GitWorkbenchSnapshotReady>();
				read.mockReturnValueOnce(stale.promise).mockReturnValueOnce(refresh.promise);
				const earlier = controller.refreshTree();
				controller.togglePath(path, true);
				await controller.waitForQueue();
				stale.resolve(tree);
				await earlier;
			}
			stage.mockReturnValueOnce(unstage.promise);
			controller.togglePath(path, false);
			await vi.waitFor(() => expect(controller.intentFor(path)?.runningMode).toBe('unstage'));
			controller.togglePath(path, true);
			await controller.refreshTree();
			controller.toggleDirectory('src', true);
			controller.includeUnstaged(path);
			expect(controller.canCommit).toBe(false);
			const commit = controller.commit();
			read.mockReturnValueOnce(refresh.promise);
			unstage.resolve({ success: true });
			await controller.waitForQueue();
			await expect(commit).resolves.toBe(false);

			controller.togglePath(path, true);
			expect(controller.canCommit).toBe(false);
			expect(stage).toHaveBeenCalledTimes(scenario === 'rename' ? 1 : 2);
			expect(controller.desiredSelectedFiles).toEqual(['other']);
			expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();

			refresh.reject(new Error('Refresh failed'));
			await vi.waitFor(() => expect(controller.lastError).toContain('Refresh failed'));
			expect(controller.canCommit).toBe(false);
			read.mockResolvedValue(snapshot([fileNode('old'), added, other]));
			await controller.refreshTree();
			expect(controller.desiredSelectedFiles).toEqual(['other']);
			expect(controller.canCommit).toBe(true);
			controller.togglePath(path, true);
			await controller.waitForQueue();
			expect(stage).toHaveBeenLastCalledWith(expect.anything(), [path], 'stage');
		},
	);

	it('generates a commit message from the currently staged files', async () => {
		mockedApi.generateCommitMessage.mockResolvedValue({
			message: 'src/app: feat: generated',
			directoryPrefix: 'src/app',
		});
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		await controller.generateMessage();

		expect(mockedApi.generateCommitMessage).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			['staged.ts'],
		);
		expect(controller.message).toBe('src/app: feat: generated');
		expect(controller.lastError).toBeNull();
	});

	it('does not overwrite a user edit while generating on the captured node', async () => {
		const generated = Promise.withResolvers<{ message: string }>();
		mockedApi.generateCommitMessage.mockReturnValueOnce(generated.promise);
		const controller = makeController();
		await controller.setProjectState({
			kind: 'available',
			project: {
				target: {
					kind: 'chat' as const,
					chatId: 'chat',
					projectPath: '/project',
					executorId: 'remote',
				},
				chatId: 'chat',
				executorId: 'remote',
				projectPath: '/project',
				effectiveProjectKey: '/project',
			},
		});
		await controller.setPresentationVisible(true);
		const pending = controller.generateMessage();
		await vi.waitFor(() => expect(mockedApi.generateCommitMessage).toHaveBeenCalledOnce());
		controller.message = 'User-authored commit';
		generated.resolve({ message: 'Generated commit' });
		await pending;
		expect(mockedApi.generateCommitMessage).toHaveBeenCalledWith(
			{ executorId: 'remote', projectPath: '/project' },
			['staged.ts'],
		);
		expect(controller.message).toBe('User-authored commit');
		controller.dispose();
	});

	it('retains commit text after an uncertain mutation without replaying it', async () => {
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'Preserved commit';
		mockedApi.gitCommitIndex.mockRejectedValueOnce(
			new ApiError(
				503,
				'Inspect the repository before trying again.',
				'GIT_MUTATION_OUTCOME_UNKNOWN',
			),
		);
		await expect(controller.commit()).resolves.toBe(false);
		expect(controller.message).toBe('Preserved commit');
		expect(controller.lastError).toContain('Inspect the repository');
		expect(mockedApi.gitCommitIndex).toHaveBeenCalledOnce();
		controller.dispose();
	});

	it('includes a root file named __proto__ in selection and staging errors', async () => {
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(snapshot([fileNode('__proto__')]));
		const stage = Promise.withResolvers<{ success: boolean }>();
		mockedApi.gitStagePaths.mockReturnValueOnce(stage.promise);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'Commit file';
		controller.togglePath('__proto__', true);
		expect(controller.desiredSelectedFiles).toEqual(['__proto__']);
		expect(controller.canCommit).toBe(true);
		stage.reject(new Error('Stage failed'));
		await controller.waitForQueue();
		expect(controller.hasErrors).toBe(true);
		expect(controller.canCommit).toBe(false);
		controller.dispose();
	});

	it('stops queued staging after uncertainty while retaining selections and commit text', async () => {
		const staging = Promise.withResolvers<{ success: boolean }>();
		mockedApi.gitStagePaths.mockReturnValueOnce(staging.promise);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'Preserved commit';
		controller.togglePath('unstaged.ts', true);
		controller.togglePath('loose.ts', true);
		staging.reject(new ApiError(503, 'Inspect the repository.', 'GIT_MUTATION_OUTCOME_UNKNOWN'));
		await expect(controller.waitForQueue()).resolves.toBe(false);
		await controller.refreshTree();
		expect(mockedApi.gitStagePaths).toHaveBeenCalledOnce();
		expect(controller.desiredSelectedFiles).toEqual(['staged.ts', 'unstaged.ts', 'loose.ts']);
		expect(controller.hasPendingStageOperations).toBe(false);
		expect(controller.hasErrors).toBe(true);
		expect(controller.message).toBe('Preserved commit');
		controller.dispose();
	});

	it('preserves the mutation failure when summary reconciliation also fails', async () => {
		const refreshSummary = vi.fn().mockResolvedValue(undefined);
		const controller = makeController({ refreshSummary });
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'Preserved commit';
		mockedApi.gitCommitIndex.mockRejectedValueOnce(
			new ApiError(503, 'Inspect the repository.', 'GIT_MUTATION_OUTCOME_UNKNOWN'),
		);
		refreshSummary.mockRejectedValue(new Error('Summary unavailable'));
		await expect(controller.commit()).resolves.toBe(false);
		expect(controller.lastError).toContain('Inspect the repository.');
		expect(controller.message).toBe('Preserved commit');
		controller.dispose();
	});

	it('does not publish a generated message into a newly selected project', async () => {
		const generated = Promise.withResolvers<{ message: string }>();
		mockedApi.generateCommitMessage.mockReturnValueOnce(generated.promise);
		const controller = makeController();
		await setProject(controller, '/project-a', '/project-a');
		await controller.setPresentationVisible(true);

		const generation = controller.generateMessage();
		await vi.waitFor(() => {
			expect(mockedApi.generateCommitMessage).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project-a' }),
				['staged.ts'],
			);
		});
		await setProject(controller, '/project-b', '/project-b');
		generated.resolve({ message: 'message for project A' });
		await generation;

		expect(controller.effectiveProjectKey).toBe('/project-b');
		expect(controller.message).toBe('');
		expect(controller.isGeneratingMessage).toBe(false);
	});

	it('cancels a pre-accept commit when queued staging retargets', async () => {
		const stage = Promise.withResolvers<{ success: boolean }>();
		mockedApi.gitStagePaths.mockReturnValueOnce(stage.promise);
		const controller = makeController();
		await setProject(controller, '/project-a', '/project-a');
		await controller.setPresentationVisible(true);
		controller.togglePath('unstaged.ts', true);
		controller.message = 'project A commit';
		const commit = controller.commit();

		await setProject(controller, '/project-b', '/project-b');
		stage.resolve({ success: true });
		await expect(commit).resolves.toBe(false);
		expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();
		expect(controller.effectiveProjectKey).toBe('/project-b');
	});

	it('keeps the visible surface open and refreshes its Git state after a successful commit', async () => {
		const refreshSummary = vi.fn().mockResolvedValue(undefined);
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
			snapshot([fileNode('staged.ts', { staged: true, hasUnstaged: false })]),
		);
		const controller = makeController({ refreshSummary });
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'test: commit';
		mockedApi.getGitWorkbenchSnapshot.mockClear();
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(snapshot([]));
		refreshSummary.mockClear();

		await expect(controller.commit()).resolves.toBe(true);

		expect(controller.isPresentationVisible).toBe(true);
		expect(mockedApi.gitCommitIndex).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			'test: commit',
		);
		expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
		expect(controller.tree).toEqual([]);
		expect(refreshSummary).toHaveBeenCalledOnce();
	});

	it.each([
		{
			kind: 'reply',
			refuse: () =>
				mockedApi.gitCommitIndex.mockResolvedValueOnce({
					success: false,
					error: 'Synthetic hook failed',
				}),
		},
		{
			kind: 'error',
			refuse: () =>
				mockedApi.gitCommitIndex.mockRejectedValueOnce(new Error('Synthetic hook failed')),
		},
	])('keeps the message and shows why Git refused a commit ($kind)', async ({ refuse }) => {
		const files = [fileNode('staged.ts', { staged: true, hasUnstaged: false })];
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValue(snapshot(files));
		refuse();
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'test: refused commit';
		mockedApi.getGitWorkbenchSnapshot.mockClear();

		await expect(controller.commit()).resolves.toBe(false);

		expect(controller.message).toBe('test: refused commit');
		expect(controller.lastError).toContain('Synthetic hook failed');
		expect(controller.isCommitting).toBe(false);
		expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledOnce();
	});

	it('reports a post-commit refresh failure without reclassifying the commit', async () => {
		const refreshSummary = vi.fn().mockResolvedValue(undefined);
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
			snapshot([fileNode('staged.ts', { staged: true, hasUnstaged: false })]),
		);
		const controller = makeController({ refreshSummary });
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'test: commit';
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(snapshot([]));
		refreshSummary.mockRejectedValueOnce(new Error('summary unavailable'));

		await expect(controller.commit()).resolves.toBe(true);

		expect(controller.tree).toEqual([]);
		expect(controller.lastError).toContain('summary unavailable');
	});

	it('keeps the controller open when staging fails', async () => {
		mockedApi.gitStagePaths.mockRejectedValueOnce(new Error('index locked'));
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.togglePath('unstaged.ts', true);
		const queueReady = await controller.waitForQueue();

		expect(queueReady).toBe(false);
		expect(controller.intentFor('unstaged.ts')?.desiredSelected).toBe(false);
		expect(controller.intentFor('unstaged.ts')?.error).toContain('index locked');
		expect(controller.treeErrorMessage).toContain('index locked');
		controller.message = 'test: commit';
		await expect(controller.commit()).resolves.toBe(false);
		expect(controller.isPresentationVisible).toBe(true);
		expect(mockedApi.gitCommitIndex).not.toHaveBeenCalled();
	});

	it('settles staging before the silent refresh finishes', async () => {
		const refresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([fileNode('unstaged.ts', { staged: false, hasUnstaged: true })]),
			)
			.mockReturnValueOnce(refresh.promise);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.togglePath('unstaged.ts', true);
		await vi.waitFor(() => {
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2);
		});

		expect(controller.isLoadingTree).toBe(false);
		expect(controller.isRefreshingTree).toBe(true);
		expect(controller.tree).toHaveLength(1);
		expect(controller.intentFor('unstaged.ts')?.actualSelected).toBe(true);
		await expect(controller.waitForQueue()).resolves.toBe(true);
		expect(controller.isRefreshingTree).toBe(true);

		refresh.resolve(snapshot([fileNode('unstaged.ts', { staged: true, hasUnstaged: false })]));
		await vi.waitFor(() => {
			expect(controller.isRefreshingTree).toBe(false);
		});
	});

	it('generates after staging without waiting for the silent refresh', async () => {
		const stage = Promise.withResolvers<{ success: boolean }>();
		const refresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		mockedApi.gitStagePaths.mockReturnValueOnce(stage.promise);
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([fileNode('unstaged.ts', { staged: false, hasUnstaged: true })]),
			)
			.mockReturnValueOnce(refresh.promise);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.togglePath('unstaged.ts', true);
		const generatePromise = controller.generateMessage();
		expect(mockedApi.generateCommitMessage).not.toHaveBeenCalled();

		stage.resolve({ success: true });
		await vi.waitFor(() => {
			expect(mockedApi.generateCommitMessage).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
				['unstaged.ts'],
			);
		});
		expect(controller.isRefreshingTree).toBe(true);

		refresh.resolve(snapshot([fileNode('unstaged.ts', { staged: true, hasUnstaged: false })]));
		await generatePromise;
		await vi.waitFor(() => {
			expect(controller.isRefreshingTree).toBe(false);
		});
	});

	it('stages descendant files in one batch when a directory is selected', async () => {
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([
					directoryNode('src', [
						fileNode('src/a.ts', { staged: false, hasUnstaged: true }),
						fileNode('src/b.ts', { staged: false, hasUnstaged: true }),
					]),
				]),
			)
			.mockResolvedValueOnce(
				snapshot([
					directoryNode('src', [
						fileNode('src/a.ts', { staged: true, hasUnstaged: false }),
						fileNode('src/b.ts', { staged: true, hasUnstaged: false }),
					]),
				]),
			);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.toggleDirectory('src', true);
		expect(await controller.waitForQueue()).toBe(true);

		expect(mockedApi.gitStagePaths).toHaveBeenCalledOnce();
		expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			['src/a.ts', 'src/b.ts'],
			'stage',
		);
		expect(Object.values(controller.intents).every((intent) => intent.desiredSelected)).toBe(true);
	});

	it('unstages staged descendant files in one batch when a directory is cleared', async () => {
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([
					directoryNode('src', [
						fileNode('src/a.ts', { staged: true, hasUnstaged: false }),
						fileNode('src/b.ts', { staged: true, hasUnstaged: false }),
					]),
				]),
			)
			.mockResolvedValueOnce(
				snapshot([
					directoryNode('src', [
						fileNode('src/a.ts', { staged: false, hasUnstaged: true }),
						fileNode('src/b.ts', { staged: false, hasUnstaged: true }),
					]),
				]),
			);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.toggleDirectory('src', false);
		expect(await controller.waitForQueue()).toBe(true);

		expect(mockedApi.gitStagePaths).toHaveBeenCalledOnce();
		expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			['src/a.ts', 'src/b.ts'],
			'unstage',
		);
		expect(Object.values(controller.intents).every((intent) => !intent.desiredSelected)).toBe(true);
	});

	it('does not restage already staged mixed files during directory staging', async () => {
		mockedApi.getGitWorkbenchSnapshot.mockResolvedValueOnce(
			snapshot([
				directoryNode('src', [
					fileNode('src/unstaged.ts', { staged: false, hasUnstaged: true }),
					fileNode('src/mixed.ts', { staged: true, hasUnstaged: true }),
				]),
			]),
		);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		controller.toggleDirectory('src', true);
		expect(await controller.waitForQueue()).toBe(true);

		expect(mockedApi.gitStagePaths).toHaveBeenCalledOnce();
		expect(mockedApi.gitStagePaths).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: 'local', projectPath: '/project' }),
			['src/unstaged.ts'],
			'stage',
		);
	});

	it('keeps the existing tree visible during manual refresh', async () => {
		const refresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		mockedApi.getGitWorkbenchSnapshot
			.mockResolvedValueOnce(
				snapshot([fileNode('staged.ts', { staged: true, hasUnstaged: false })]),
			)
			.mockReturnValueOnce(refresh.promise);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);

		const refreshPromise = controller.refreshTree();
		await vi.waitFor(() => {
			expect(mockedApi.getGitWorkbenchSnapshot).toHaveBeenCalledTimes(2);
		});

		expect(controller.isLoadingTree).toBe(false);
		expect(controller.isRefreshingTree).toBe(true);
		expect(controller.tree).toHaveLength(1);

		refresh.resolve(snapshot([fileNode('staged.ts', { staged: true, hasUnstaged: false })]));
		await refreshPromise;
		expect(controller.isRefreshingTree).toBe(false);
	});

	it('keeps drafts and trees scoped to the selected physical worktree', async () => {
		const project = targetCandidate('/project', {
			source: 'chat-project',
			isCurrent: true,
		});
		const worktree = targetCandidate('/repo/worktree', { isCurrent: false });
		mockedApi.getGitTargetCandidates.mockResolvedValue({
			targets: [project, worktree],
		});
		mockedApi.getGitWorkbenchSnapshot.mockImplementation(async ({ projectPath }) =>
			snapshot([
				fileNode(projectPath === '/project' ? 'project.ts' : 'worktree.ts', {
					staged: true,
					hasUnstaged: false,
				}),
			]),
		);
		const controller = makeController();
		await setProject(controller, '/project', '/project');
		await controller.setPresentationVisible(true);
		controller.message = 'Project draft';

		await controller.target.selectTarget(worktree);
		expect(controller.projectPath).toBe('/repo/worktree');
		expect(controller.fileNodes.map((node) => node.path)).toEqual(['worktree.ts']);
		expect(controller.message).toBe('');
		expect(controller.retainedDraftCount).toBe(1);
		controller.message = 'Worktree draft';

		await controller.target.selectTarget(project);
		expect(controller.projectPath).toBe('/project');
		expect(controller.fileNodes.map((node) => node.path)).toEqual(['project.ts']);
		expect(controller.message).toBe('Project draft');
		expect(controller.retainedDraftCount).toBe(2);
	});

	it('keeps authored messages without pinning every old target tree', async () => {
		const targets = Array.from({ length: 12 }, (_, index) => targetCandidate(`/repo/${index}`));
		mockedApi.getGitTargetCandidates.mockResolvedValue({ targets });
		mockedApi.getGitWorkbenchSnapshot.mockImplementation(async () =>
			snapshot([fileNode('synthetic.ts', { staged: true, hasUnstaged: false })]),
		);
		const controller = makeController();
		await setProject(controller, '/repo/0', '/repo/0');
		await controller.setPresentationVisible(true);
		for (const [index, target] of targets.entries()) {
			await controller.target.selectTarget(target);
			controller.message = `Draft ${index}`;
		}
		const fresh = Promise.withResolvers<GitWorkbenchSnapshotReady>();
		mockedApi.getGitWorkbenchSnapshot.mockReturnValueOnce(fresh.promise);
		const restore = controller.target.selectTarget(targets[0]);
		await vi.waitFor(() => expect(controller.message).toBe('Draft 0'));
		expect(controller.tree).toEqual([]);
		fresh.resolve(snapshot([fileNode('fresh.ts', { staged: true })]));
		await restore;
		expect(controller.fileNodes.map((node) => node.path)).toEqual(['fresh.ts']);
		expect(controller.retainedDraftCount).toBe(12);
	});

	it('does not publish a generated message after invalidation retargets the same chat', async () => {
		const generation = Promise.withResolvers<{ message: string }>();
		mockedApi.generateCommitMessage.mockReturnValueOnce(generation.promise);
		const project = targetCandidate('/project');
		const worktree = targetCandidate('/repo/worktree', {
			branch: 'feature',
			isCurrent: false,
		});
		mockedApi.getGitTargetCandidates.mockResolvedValue({
			targets: [project, worktree],
		});
		const controller = makeController();
		await setProject(controller, 'chat', '/project');
		await controller.setPresentationVisible(true);
		await controller.target.selectTarget(worktree);
		await vi.waitFor(() => expect(controller.target.isLoadingTargets).toBe(false));

		const pending = controller.generateMessage();
		await vi.waitFor(() =>
			expect(mockedApi.generateCommitMessage).toHaveBeenCalledWith(
				expect.objectContaining({ executorId: 'local', projectPath: '/repo/worktree' }),
				['staged.ts'],
			),
		);
		mockedApi.getGitTargetCandidates.mockResolvedValueOnce({
			targets: [project],
		});
		await controller.target.refreshForInvalidation('/repo/worktree', 1);
		generation.resolve({ message: 'Stale project message' });
		await pending;

		expect(controller.projectPath).toBe('/project');
		expect(controller.message).toBe('');
	});
});
