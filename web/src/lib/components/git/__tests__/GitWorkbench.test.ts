import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { GitWorkbenchStore } from '$lib/git/workbench/git-workbench.svelte.js';
import type { GitWorkbenchTarget } from '$lib/git/workbench/git-workbench-types.js';
import { createGitPatchIndex } from '$lib/git/review/git-patch-index.js';
import {
	buildGitVirtualReviewRowSource,
	emptyGitVirtualReviewRowSource,
} from '$lib/git/review/git-virtual-review-row-source.js';
import GitWorkbenchTestHost from './GitWorkbenchTestHost.svelte';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';

function makeTarget(): GitWorkbenchTarget {
	return {
		executorId: 'local',
		projectPath: '/project',
		repoRoot: '/project',
		worktreePath: '/project',
		label: 'project',
		source: 'chat-project',
	};
}

function makeWorkbenchStub(target: GitWorkbenchTarget | null = null): GitWorkbenchStore {
	const files = {
		hasCommits: true,
		isLoadingTree: false,
		treePaneWidthPx: 300,
		collapsedDirs: new Set<string>(),
		treeSearchQuery: '',
		totalChangedFiles: 0,
		visibleChangedFiles: 0,
		filteredTree: [],
		selectedFile: null,
		hideGenerated: false,
		hideOtherTabFiles: false,
		hideOtherTabFilesLabel: 'Hide staged',
		activeTab: 'unstaged',
		setTreePaneWidth: vi.fn(),
		previewTreePaneWidth: vi.fn(),
		toggleDirCollapsed: vi.fn(),
		firstVisibleFileInDirectory: vi.fn(() => null),
		previousVisibleFile: vi.fn(() => null),
		nextVisibleFile: vi.fn(() => null),
		unstagedFileCount: () => 0,
		stagedFileCount: () => 0,
	};
	const review = {
		rowSource: emptyGitVirtualReviewRowSource(),
		scrollRequest: null,
		summary: null,
		fileBodies: {},
	};
	const selection = {
		selectedLineKeys: new Set<string>(),
		hasSelection: false,
		toggleLineSelection: vi.fn(),
		selectLineRange: vi.fn(),
		clearSelection: vi.fn(),
	};
	const staging = {
		pendingDiscardFile: null,
		hasPendingOperations: false,
		stageSelectedLines: vi.fn(),
		unstageSelectedLines: vi.fn(),
		stageFile: vi.fn(),
		unstageFile: vi.fn(),
		stageDirectory: vi.fn(),
		unstageDirectory: vi.fn(),
		stageHunk: vi.fn(),
		unstageHunk: vi.fn(),
		stageLine: vi.fn(),
		unstageLine: vi.fn(),
		requestDiscard: vi.fn(),
		confirmDiscard: vi.fn(),
		cancelDiscard: vi.fn(),
		isFilePending: () => false,
		isDirectoryPending: () => false,
	};
	const initialCommit = {
		isCreating: false,
		create: vi.fn(),
	};
	const drafts = {
		commentComposer: {
			open: false,
			focusPending: false,
			filePath: '',
			side: 'after',
			line: 0,
			body: '',
			severity: 'note',
		},
		openCommentComposer: vi.fn(),
		markCommentComposerFocused: vi.fn(),
		setCommentBody: vi.fn(),
		setCommentSeverity: vi.fn(),
		appendComment: vi.fn(),
		closeCommentComposer: vi.fn(),
		commentFeedback: null,
		commentError: null,
	};
	const porcelain = {
		inspectorView: 'none',
		setInspectorView: vi.fn(),
		cancelActiveLoad: vi.fn(),
	};

	return {
		target,
		files,
		review,
		selection,
		staging,
		initialCommit,
		drafts,
		porcelain,
		lastError: null,
		repositoryError: null,
		isInitialLoadPending: false,
		isExternallyStale: false,
		pendingDiscardFile: null,
		setTarget: vi.fn().mockResolvedValue(undefined),
		selectFile: vi.fn().mockResolvedValue(undefined),
		selectPreviousFile: vi.fn().mockResolvedValue(undefined),
		selectNextFile: vi.fn().mockResolvedValue(undefined),
		setActiveTab: vi.fn(),
		setHideGenerated: vi.fn(),
		setHideOtherTabFiles: vi.fn(),
		handleReviewBodyDemand: vi.fn(),
		dismissError: vi.fn(),
	} as unknown as GitWorkbenchStore;
}

describe('GitWorkbench', () => {
	let restoreResizeObserver: () => void;

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
		localStorage.removeItem(LOCAL_STORAGE_KEYS.gitDiffDocumentFileTreeVisible);
	});

	afterEach(() => {
		restoreResizeObserver();
		localStorage.removeItem(LOCAL_STORAGE_KEYS.gitDiffDocumentFileTreeVisible);
	});

	it('shows an initial loading state before the store adopts the rendered target', () => {
		render(GitWorkbenchTestHost, {
			props: {
				target: makeTarget(),
				presentation: 'window-main',
				wb: makeWorkbenchStub(),
				diffFontSize: 12,
			},
		});

		expect(screen.getByText('Loading Git changes...')).toBeTruthy();
		expect(screen.queryByText('No changed files')).toBeNull();
	});

	it('uses tabs whenever the host is too narrow for the side-by-side layout', async () => {
		const target = makeTarget();
		const { container } = render(GitWorkbenchTestHost, {
			props: {
				target,
				presentation: 'window-main',
				wb: makeWorkbenchStub(target),
				diffFontSize: 12,
			},
		});
		const workbench = container.querySelector('[data-git-workbench]');
		expect(workbench).toBeTruthy();
		if (!workbench) return;

		ResizeObserverHarness.emit(workbench, 1_100);
		await waitFor(() => expect(workbench.getAttribute('data-git-layout')).toBe('wide'));
		expect(container.querySelector('[data-git-tree-resizer]')).toBeTruthy();
		screen.getByRole('button', { name: 'Hide file tree' });
		expect(container.querySelector('[data-workspace-fullscreen-toggle]')).toBeNull();
		const diffSurface = container.querySelector<HTMLElement>('[data-git-virtual-diff-root]');
		expect(diffSurface).toBeTruthy();
		expect(diffSurface?.dataset.workspaceScrollRegion).toBe('primary');
		expect(
			container.querySelector<HTMLElement>('[data-git-files-pane] [data-workspace-scroll-region]')
				?.dataset.workspaceScrollRegion,
		).toBe('contextual');

		ResizeObserverHarness.emit(workbench, 700);
		await waitFor(() => expect(workbench.getAttribute('data-git-layout')).toBe('narrow'));
		expect(container.querySelector('[data-git-tree-resizer]')).toBeNull();
		expect(container.querySelector('[data-workspace-fullscreen-toggle]')).toBeNull();
		expect(container.querySelector('[data-git-virtual-diff-root]')).toBe(diffSurface);
		expect(container.querySelector('[data-git-segmented-navigation]')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Files' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Diff' })).toBeTruthy();

		ResizeObserverHarness.emit(workbench, 480);
		await waitFor(() => expect(workbench.getAttribute('data-git-layout')).toBe('narrow'));
		expect(container.querySelector('[data-git-segmented-navigation]')).toBeTruthy();
		expect(container.querySelector('[data-git-virtual-diff-root]')).toBe(diffSurface);

		const filesPane = container.querySelector('[data-git-files-pane]');
		const diffPane = container.querySelector('[data-git-diff-pane]');
		expect(filesPane?.getAttribute('aria-hidden')).toBe('false');
		expect(diffPane?.getAttribute('aria-hidden')).toBe('true');

		await fireEvent.click(screen.getByRole('button', { name: 'Diff' }));
		expect(filesPane?.getAttribute('aria-hidden')).toBe('true');
		expect(diffPane?.getAttribute('aria-hidden')).toBe('false');
		expect(container.querySelector('[data-git-virtual-diff-root]')).toBe(diffSurface);

		await fireEvent.click(screen.getByRole('button', { name: 'Files' }));
		expect(filesPane?.getAttribute('aria-hidden')).toBe('false');
		expect(diffPane?.getAttribute('aria-hidden')).toBe('true');
		expect(container.querySelector('[data-git-virtual-diff-root]')).toBe(diffSurface);
	});

	it('hides and restores the file tree in the wide layout', async () => {
		const target = makeTarget();
		const { container } = render(GitWorkbenchTestHost, {
			props: {
				target,
				presentation: 'window-main',
				wb: makeWorkbenchStub(target),
				diffFontSize: 12,
			},
		});
		const workbench = container.querySelector<HTMLElement>('[data-git-workbench]');
		expect(workbench).toBeTruthy();
		if (!workbench) return;

		ResizeObserverHarness.emit(workbench, 1_100);
		await waitFor(() => expect(workbench.dataset.gitLayout).toBe('wide'));

		const panes = container.querySelector<HTMLElement>('[data-git-wide-layout]');
		const filesPane = container.querySelector<HTMLElement>('[data-git-files-pane]');
		expect(panes?.style.gridTemplateColumns).toContain('300px 6px');
		expect(container.querySelector('[data-git-tree-resizer]')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Hide file tree' }));

		expect(filesPane?.getAttribute('aria-hidden')).toBe('true');
		expect(filesPane?.hasAttribute('inert')).toBe(true);
		expect(panes?.style.gridTemplateColumns).toBe('0px minmax(0,1fr)');
		expect(container.querySelector('[data-git-tree-resizer]')).toBeNull();
		expect(localStorage.getItem(LOCAL_STORAGE_KEYS.gitDiffDocumentFileTreeVisible)).toBe('false');

		await fireEvent.click(screen.getByRole('button', { name: 'Show file tree' }));

		expect(filesPane?.getAttribute('aria-hidden')).toBe('false');
		expect(panes?.style.gridTemplateColumns).toContain('300px 6px');
		expect(container.querySelector('[data-git-tree-resizer]')).toBeTruthy();
	});

	it.each([
		{ tab: 'unstaged', verb: 'Stage' },
		{ tab: 'staged', verb: 'Unstage' },
	] as const)('sends every $verb action to the shown repository', async ({ tab, verb }) => {
		const target = makeTarget();
		const wb = makeWorkbenchStub(target);
		const patch = '@@ -1,2 +1,2 @@\n shared\n-old line\n+new line\n';
		const path = 'src/a.ts';
		const reviewed = {
			path,
			indexStatus: 'M',
			workTreeStatus: 'M',
			category: 'normal' as const,
			additions: 1,
			deletions: 1,
			estimatedRows: 4,
			bodyState: 'loaded' as const,
			bodyFingerprint: 'fingerprint',
			isGenerated: false,
			isBinary: false,
			isTooLarge: false,
		};
		const node = {
			path,
			name: 'a.ts',
			kind: 'file' as const,
			indexStatus: 'M',
			workTreeStatus: 'M',
			staged: true,
			hasUnstaged: true,
			changeKind: 'modified' as const,
		};
		Object.assign(wb.files, {
			activeTab: tab,
			totalChangedFiles: 1,
			visibleChangedFiles: 1,
			filteredTree: [
				{
					path: 'src',
					name: 'src',
					kind: 'directory',
					staged: true,
					hasUnstaged: true,
					children: [node],
				},
			],
		});
		Object.assign(wb.review, {
			rowSource: buildGitVirtualReviewRowSource({
				summary: {
					document: { executorId: 'local', instanceId: 'test-instance', documentId: 'document-1' },
					documentId: 'document-1',
					project: '/project',
					context: 5,
					files: [reviewed],
					limits: {
						maxSummaryFiles: 100,
						maxBodyBatchFiles: 20,
						maxLoadedRows: 10_000,
						maxLoadedPatchBytes: 1_000_000,
						maxFileRows: 1_000,
						maxFilePatchBytes: 100_000,
						maxLineBytes: 10_000,
						maxContextLines: 20,
						bodyConcurrency: 2,
					},
				},
				visibleFilePaths: [path],
				fileBodies: {
					[path]: {
						patchDigest: 'a'.repeat(64),
						path,
						bodyFingerprint: 'fingerprint',
						bodyState: 'loaded',
						category: 'normal',
						isBinary: false,
						isTooLarge: false,
						renderedRowCount: 4,
						patchBytes: patch.length,
						patch,
						patchIndex: createGitPatchIndex(patch),
					},
				},
				loadingBodies: new Set(),
				focusedFilePath: path,
				diffMode: 'unified',
				contextLines: 5,
				interaction: {
					kind: 'workbench',
					activeTab: tab,
					composerState: wb.drafts.commentComposer,
					selectedLineKeys: new Set(),
				},
			}),
		});
		const { container } = render(GitWorkbenchTestHost, {
			props: { target, presentation: 'window-main', wb, diffFontSize: 12 },
		});
		const workbench = container.querySelector<HTMLElement>('[data-git-workbench]')!;
		ResizeObserverHarness.emit(workbench, 1_100);
		await waitFor(() => expect(workbench.dataset.gitLayout).toBe('wide'));
		const tree = within(container.querySelector<HTMLElement>('[data-git-files-pane]')!);
		await fireEvent.click(tree.getByTitle(`${verb} directory`));
		await fireEvent.click(tree.getByTitle(`${verb} file`));
		await fireEvent.click(screen.getByTitle(`${verb} hunk`));
		await fireEvent.click(screen.getAllByTitle(`${verb} line`)[1]!);

		const { staging } = wb;
		const [used, unused] =
			tab === 'unstaged'
				? [
						[staging.stageDirectory, staging.stageFile, staging.stageHunk, staging.stageLine],
						[
							staging.unstageDirectory,
							staging.unstageFile,
							staging.unstageHunk,
							staging.unstageLine,
						],
					]
				: [
						[
							staging.unstageDirectory,
							staging.unstageFile,
							staging.unstageHunk,
							staging.unstageLine,
						],
						[staging.stageDirectory, staging.stageFile, staging.stageHunk, staging.stageLine],
					];
		const file = expect.objectContaining({ filePath: path });
		expect(used.map((action) => vi.mocked(action).mock.calls)).toEqual([
			[[target, 'src']],
			[[target, path]],
			[[target, file, 0]],
			[[target, file, 2]],
		]);
		for (const action of unused) expect(action).not.toHaveBeenCalled();
	});

	it('discards a file only after the confirmation', async () => {
		const target = makeTarget();
		const wb = makeWorkbenchStub(target);
		const path = 'src/a.ts';
		Object.assign(wb.files, {
			totalChangedFiles: 1,
			visibleChangedFiles: 1,
			filteredTree: [
				{
					path,
					name: 'a.ts',
					kind: 'file',
					indexStatus: ' ',
					workTreeStatus: 'M',
					staged: false,
					hasUnstaged: true,
					changeKind: 'modified',
				},
			],
		});
		const props = { target, presentation: 'window-main' as const, wb, diffFontSize: 12 };
		const view = render(GitWorkbenchTestHost, { props });
		const workbench = view.container.querySelector<HTMLElement>('[data-git-workbench]')!;
		ResizeObserverHarness.emit(workbench, 1_100);
		await waitFor(() => expect(workbench.dataset.gitLayout).toBe('wide'));
		await fireEvent.click(screen.getByTitle('Discard changes'));
		expect(wb.staging.requestDiscard).toHaveBeenCalledExactlyOnceWith(path);
		expect(screen.queryByRole('dialog')).toBeNull();
		view.unmount();

		Object.assign(wb.staging, { pendingDiscardFile: path });
		render(GitWorkbenchTestHost, { props });
		const dialog = within(await screen.findByRole('dialog'));
		expect(dialog.getByText(/discard changes in "a\.ts"/)).toBeTruthy();
		await fireEvent.click(dialog.getByRole('button', { name: 'Cancel' }));
		expect(wb.staging.cancelDiscard).toHaveBeenCalledOnce();
		expect(wb.staging.confirmDiscard).not.toHaveBeenCalled();
		await fireEvent.click(dialog.getByRole('button', { name: 'Discard' }));
		expect(wb.staging.confirmDiscard).toHaveBeenCalledExactlyOnceWith(target);
	});

	it('omits duplicate window chrome on desktop and mobile', async () => {
		const target = makeTarget();
		const sidebar = render(GitWorkbenchTestHost, {
			props: {
				target,
				presentation: 'window-sidebar',
				wb: makeWorkbenchStub(target),
				diffFontSize: 12,
			},
		});
		const sidebarWorkbench = sidebar.container.querySelector<HTMLElement>('[data-git-workbench]');
		expect(sidebarWorkbench).toBeTruthy();
		if (!sidebarWorkbench) return;
		ResizeObserverHarness.emit(sidebarWorkbench, 1_100);
		await waitFor(() => expect(sidebarWorkbench.dataset.gitLayout).toBe('wide'));
		expect(sidebar.container.querySelector('[data-workspace-fullscreen-toggle]')).toBeNull();

		sidebar.unmount();
		const mobile = render(GitWorkbenchTestHost, {
			props: {
				target,
				presentation: 'mobile',
				wb: makeWorkbenchStub(target),
				diffFontSize: 12,
			},
		});
		const mobileWorkbench = mobile.container.querySelector<HTMLElement>('[data-git-workbench]');
		expect(mobileWorkbench).toBeTruthy();
		if (!mobileWorkbench) return;
		ResizeObserverHarness.emit(mobileWorkbench, 1_100);
		await waitFor(() => expect(mobileWorkbench.dataset.gitLayout).toBe('narrow'));
		expect(mobile.container.querySelector('[data-workspace-fullscreen-toggle]')).toBeNull();
	});

	it('resumes the mobile comment draft only on its active workbench and target', async () => {
		const target = makeTarget();
		const wb = new GitWorkbenchStore();
		vi.spyOn(wb, 'refresh').mockResolvedValue();
		await wb.setTarget(target);
		wb.drafts.openCommentComposer('first.ts', 'after', 1);
		const props = { target, presentation: 'mobile' as const, wb, diffFontSize: 12 };
		const view = render(GitWorkbenchTestHost, { props });
		const textarea = within(await screen.findByRole('dialog')).getByRole('textbox');
		await fireEvent.input(textarea, { target: { value: 'Synthetic draft' } });
		await view.rerender({ ...props, active: false });
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(wb.drafts.commentComposer.body).toBe('Synthetic draft');
		await view.rerender({ ...props, active: true });
		const restored = within(await screen.findByRole('dialog')).getByRole<HTMLTextAreaElement>(
			'textbox',
		);
		expect(restored.value).toBe('Synthetic draft');
		expect(document.activeElement).toBe(restored);
		const replacement = {
			...target,
			projectPath: '/other',
			repoRoot: '/other',
			worktreePath: '/other',
		};
		await wb.setTarget(replacement);
		await view.rerender({ ...props, target: replacement });
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});
