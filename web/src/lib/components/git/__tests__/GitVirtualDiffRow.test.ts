import type { GitReviewFileBody } from '$lib/git/review/git-review-body-index.js';
import { fireEvent, render, screen } from '@testing-library/svelte';
import type { ComponentProps } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import type { GitReviewFileSummary } from '$lib/api/git';
import type { GitVirtualReviewRow } from '$lib/git/review/git-virtual-review-document.svelte.js';
import { createGitPatchIndex } from '$lib/git/review/git-patch-index.js';
import { buildGitVirtualReviewRowSource } from '$lib/git/review/git-virtual-review-row-source.js';
import type { GitDiffSyntaxResults } from '$lib/git/review/git-diff-syntax.js';
import GitVirtualDiffRow from '../GitVirtualDiffRow.svelte';

function buildVirtualRows(options: Parameters<typeof buildGitVirtualReviewRowSource>[0]) {
	const source = buildGitVirtualReviewRowSource(options);
	return source.rowsInRange(0, source.rowCount);
}

type DiffContentRow = Extract<GitVirtualReviewRow, { kind: 'unified-row' | 'split-row' }>;
type UnifiedContentRow = Extract<GitVirtualReviewRow, { kind: 'unified-row' }>;
type SplitContentRow = Extract<GitVirtualReviewRow, { kind: 'split-row' }>;
type GitVirtualDiffRowProps = ComponentProps<typeof GitVirtualDiffRow>;

const file: GitReviewFileSummary = {
	path: 'src/example.ts',
	indexStatus: ' ',
	workTreeStatus: 'M',
	category: 'normal',
	additions: 1,
	deletions: 1,
	estimatedRows: 4,
	bodyState: 'loaded',
	bodyFingerprint: 'fingerprint:src/example.ts',
	isGenerated: false,
	isBinary: false,
	isTooLarge: false,
};

function syntaxResults(): GitDiffSyntaxResults {
	return {
		[file.path]: {
			cacheKey: 'syntax',
			filePath: file.path,
			bodyFingerprint: file.bodyFingerprint,
			before: {
				path: file.path,
				languageKey: 'typescript',
				lines: new Map([
					[0, [{ text: 'old line', className: 'cm-code-string' }]],
					[2, [{ text: 'shared line', className: 'cm-code-name' }]],
				]),
				characterCount: 19,
				segmentCount: 2,
			},
			after: {
				path: file.path,
				languageKey: 'typescript',
				lines: new Map([
					[1, [{ text: 'new line', className: 'cm-code-keyword' }]],
					[2, [{ text: 'shared line', className: 'cm-code-comment' }]],
				]),
				characterCount: 19,
				segmentCount: 2,
			},
			characterCount: 38,
			segmentCount: 4,
		},
	};
}

function buildRows(diffMode: 'unified' | 'split', highlighted = false): DiffContentRow[] {
	const patch =
		'diff --git a/src/example.ts b/src/example.ts\n@@ -1,2 +1,2 @@\n-old line\n+new line\n shared line\n';
	const body: GitReviewFileBody = {
		patchDigest: 'a'.repeat(64),
		path: file.path,
		bodyFingerprint: file.bodyFingerprint,
		bodyState: 'loaded',
		category: 'normal',
		isBinary: false,
		isTooLarge: false,
		renderedRowCount: 4,
		patchBytes: patch.length,
		patch,
		patchIndex: createGitPatchIndex(patch),
	};
	return buildVirtualRows({
		summary: {
			document: { executorId: 'local', instanceId: 'test-instance', documentId: 'document-1' },
			documentId: 'document-1',
			project: '/project',
			context: 5,
			files: [file],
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
		visibleFilePaths: [file.path],
		fileBodies: { [file.path]: body },
		loadingBodies: new Set(),
		focusedFilePath: file.path,
		diffMode,
		contextLines: 5,
		interaction: {
			kind: 'workbench',
			activeTab: 'unstaged',
			composerState: {
				open: false,
				focusPending: false,
				filePath: '',
				side: 'after',
				line: 0,
				body: '',
				severity: 'note',
			},
			selectedLineKeys: new Set(),
		},
		...(highlighted ? { syntaxResults: syntaxResults() } : {}),
	}).filter((row): row is DiffContentRow => row.kind === 'unified-row' || row.kind === 'split-row');
}

function renderRowInteraction(): Extract<
	GitVirtualDiffRowProps['interaction'],
	{ kind: 'workbench' }
> {
	return {
		kind: 'workbench',
		showInlineCommentComposer: true,
		activeTab: 'unstaged',
		selectedLineKeys: new Set(),
		operationPending: false,
		composerState: {
			open: false,
			focusPending: false,
			filePath: '',
			side: 'after',
			line: 0,
			body: '',
			severity: 'note',
		},
		commentFeedback: null,
		commentError: null,
		commentCopyText: null,
		onToggleLineSelection: vi.fn(),
		onSelectLineRange: vi.fn(),
		onStageHunk: vi.fn(),
		onUnstageHunk: vi.fn(),
		onStageLine: vi.fn(),
		onUnstageLine: vi.fn(),
		onAddComment: vi.fn(),
		onOpenChat: vi.fn(),
	};
}

function renderRow(row: DiffContentRow, overrides: Partial<GitVirtualDiffRowProps> = {}) {
	const props: GitVirtualDiffRowProps = {
		row,
		fontSize: 12,
		interaction: renderRowInteraction(),
		...overrides,
	};
	return { ...render(GitVirtualDiffRow, { props }), props };
}

function findUnifiedRow(kind: 'add' | 'context', highlighted = false): UnifiedContentRow {
	return buildRows('unified', highlighted).find(
		(row): row is UnifiedContentRow => row.kind === 'unified-row' && row.view.row.kind === kind,
	)!;
}

function findSplitChangeRow(highlighted = false): SplitContentRow {
	return buildRows('split', highlighted).find(
		(row): row is SplitContentRow => row.kind === 'split-row' && row.view.left?.cell.kind === 'del',
	)!;
}

describe('GitVirtualDiffRow', () => {
	it('opens review from changed and context rows in unified mode', async () => {
		const onAddCommentForFile = vi.fn();
		const addedRow = findUnifiedRow('add');
		const contextRow = findUnifiedRow('context');

		const added = renderRow(addedRow, {
			interaction: { ...renderRowInteraction(), onAddComment: onAddCommentForFile },
		});
		await fireEvent.click(screen.getByText('+new line'));
		expect(onAddCommentForFile).toHaveBeenLastCalledWith('src/example.ts', 'after', 1);
		added.unmount();

		renderRow(contextRow, {
			interaction: { ...renderRowInteraction(), onAddComment: onAddCommentForFile },
		});
		await fireEvent.click(screen.getByText(/shared line/));
		expect(onAddCommentForFile).toHaveBeenLastCalledWith('src/example.ts', 'after', 2);
	});

	it('targets the before side from the old-line gutter in unified mode', async () => {
		const onAddCommentForFile = vi.fn();
		const contextRow = findUnifiedRow('context');
		const { container } = renderRow(contextRow, {
			interaction: { ...renderRowInteraction(), onAddComment: onAddCommentForFile },
		});
		const lineButtons = container.querySelectorAll<HTMLElement>(
			'[data-git-diff-review-row] > button',
		);

		await fireEvent.click(lineButtons[0]!);

		expect(onAddCommentForFile).toHaveBeenCalledWith('src/example.ts', 'before', 2);
	});

	it('keeps modifier-click line selection without opening review', async () => {
		const addedRow = findUnifiedRow('add');
		const selectableLineKeys = vi.fn(addedRow.selectableLineKeys);
		const onAddCommentForFile = vi.fn();
		const onToggleLineSelection = vi.fn();
		renderRow(
			{ ...addedRow, selectableLineKeys },
			{
				interaction: {
					...renderRowInteraction(),
					onAddComment: onAddCommentForFile,
					onToggleLineSelection,
				},
			},
		);

		await fireEvent.click(screen.getByText('+new line'), { ctrlKey: true });

		expect(onToggleLineSelection).toHaveBeenCalledWith(
			addedRow.view.selectionKey,
			addedRow.actionTarget,
		);
		expect(onAddCommentForFile).not.toHaveBeenCalled();
		expect(selectableLineKeys).not.toHaveBeenCalled();
	});

	it('enumerates selectable lines only for shift-click with a selection anchor', async () => {
		const row = findUnifiedRow('add');
		const keys = row.selectableLineKeys();
		const selectableLineKeys = vi.fn(() => keys);
		const onSelectLineRange = vi.fn();
		renderRow(
			{ ...row, selectableLineKeys },
			{
				interaction: {
					...renderRowInteraction(),
					selectedLineKeys: new Set([keys[0]]),
					onSelectLineRange,
				},
			},
		);
		const line = screen.getByText('+new line');
		await fireEvent.click(line);
		expect(selectableLineKeys).not.toHaveBeenCalled();
		await fireEvent.click(line, { shiftKey: true });
		expect(selectableLineKeys).toHaveBeenCalledOnce();
		expect(onSelectLineRange).toHaveBeenCalledWith(
			keys[0],
			row.view.selectionKey,
			keys,
			row.actionTarget,
		);
	});

	it('isolates the unified stage button from review activation', async () => {
		const addedRow = findUnifiedRow('add');
		const onAddCommentForFile = vi.fn();
		const onStageLine = vi.fn();
		renderRow(addedRow, {
			interaction: {
				...renderRowInteraction(),
				onAddComment: onAddCommentForFile,
				onStageLine,
			},
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Stage line' }));

		expect(onStageLine).toHaveBeenCalledWith(addedRow.actionTarget, 1);
		expect(onAddCommentForFile).not.toHaveBeenCalled();
	});

	it('renders the comment icon as a floating hover affordance', () => {
		const addedRow = findUnifiedRow('add');
		const { container } = renderRow(addedRow);

		const affordance = container.querySelector<HTMLElement>('[data-git-comment-affordance]');
		expect(affordance).not.toBeNull();
		expect(affordance?.className).toContain('absolute');
		expect(affordance?.className).toContain('group-hover/diff-cell:opacity-100');
		expect(container.querySelector('[data-git-diff-review-row]')).not.toBeNull();
	});

	it.each(['unified', 'split'] as const)(
		'contains inline composer margins in the measured %s row',
		(diffMode) => {
			const row = buildRows(diffMode).find((candidate) => !candidate.view.isHunkHeader);
			expect(row).toBeDefined();
			if (!row) return;
			const { container } = renderRow(row);

			expect(
				container.querySelector('[data-git-diff-content-row]')?.classList.contains('flow-root'),
			).toBe(true);
			const contentRow = container.querySelector<HTMLElement>('[data-git-diff-content-row]');
			expect(contentRow?.classList.contains('font-mono')).toBe(true);
			expect(contentRow?.style.lineHeight).toBe('18px');
		},
	);

	it.each(['unified', 'split'] as const)(
		'keeps explicit %s diff sizes on content while sharing row line-height',
		(diffMode) => {
			const rows = buildRows(diffMode);
			const content = renderRow(
				rows.find((row) => !row.view.isHunkHeader)!,
				{ fontSize: 20 },
			);
			const header = renderRow(
				rows.find((row) => row.view.isHunkHeader)!,
				{ fontSize: 20 },
			);

			for (const { container } of [content, header]) {
				const wrapper = container.querySelector<HTMLElement>('[data-git-diff-content-row]');
				expect(wrapper?.style.lineHeight).toBe('30px');
				expect(wrapper?.style.fontSize).toBe('');
				expect(wrapper?.classList.contains('font-mono')).toBe(true);
			}

			const reviewRow = content.container.querySelector<HTMLElement>('[data-git-diff-review-row]');
			expect(reviewRow?.style.fontSize).toBe('20px');
			expect(reviewRow?.classList.contains('typography-code-diff')).toBe(true);
			const headerText = header.container.querySelector<HTMLElement>('span.typography-code-diff');
			expect(headerText?.style.fontSize).toBe('16px');
		},
	);

	it('does not render the inline composer when the workbench uses its mobile modal', () => {
		const addedRow = findUnifiedRow('add');
		addedRow.view = { ...addedRow.view, showComposer: true };
		const interaction = renderRowInteraction();
		interaction.showInlineCommentComposer = false;
		interaction.composerState = {
			open: true,
			focusPending: true,
			filePath: addedRow.file.path,
			side: 'after',
			line: 1,
			body: '',
			severity: 'note',
		};

		const { container } = renderRow(addedRow, { interaction });

		expect(container.querySelector('[data-git-comment-composer]')).toBeNull();
	});

	it('opens the correct review side in split mode and isolates staging', async () => {
		const splitRow = findSplitChangeRow();
		const onAddCommentForFile = vi.fn();
		const onStageLine = vi.fn();
		renderRow(splitRow, {
			interaction: {
				...renderRowInteraction(),
				onAddComment: onAddCommentForFile,
				onStageLine,
			},
		});

		await fireEvent.click(screen.getByText('-old line'));
		expect(onAddCommentForFile).toHaveBeenLastCalledWith('src/example.ts', 'before', 1);
		await fireEvent.click(screen.getByText('+new line'));
		expect(onAddCommentForFile).toHaveBeenLastCalledWith('src/example.ts', 'after', 1);

		onAddCommentForFile.mockClear();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Stage line' })[0]);
		expect(onStageLine).toHaveBeenCalledWith(splitRow.actionTarget, 0);
		expect(onAddCommentForFile).not.toHaveBeenCalled();
	});

	it('uses native buttons for keyboard-reachable review activation', () => {
		const addedRow = findUnifiedRow('add');
		const { container } = renderRow(addedRow);

		expect(screen.getByText('+new line').closest('button')).not.toBeNull();
		for (const button of container.querySelectorAll('button')) {
			expect(button.textContent?.trim() || button.getAttribute('aria-label')).toBeTruthy();
		}
	});

	it('renders unified syntax spans without absorbing the diff prefix', async () => {
		const row = findUnifiedRow('add', true);
		const onAddComment = vi.fn();
		const { container } = renderRow(row, {
			interaction: { ...renderRowInteraction(), onAddComment },
		});
		const token = container.querySelector<HTMLElement>('.cm-code-keyword');
		const text = token?.closest<HTMLElement>('.code-highlight');

		expect(token?.textContent).toBe('new line');
		expect(text?.textContent).toBe('+new line');
		expect(text?.childNodes[0]?.textContent).toBe('+');
		await fireEvent.click(token!);
		expect(onAddComment).toHaveBeenCalledWith(file.path, 'after', 1);
	});

	it('renders independent before and after syntax in split mode', () => {
		const { container } = renderRow(findSplitChangeRow(true));
		const before = container.querySelector<HTMLElement>('.cm-code-string');
		const after = container.querySelector<HTMLElement>('.cm-code-keyword');

		expect(before?.closest('.code-highlight')?.textContent).toBe('-old line');
		expect(after?.closest('.code-highlight')?.textContent).toBe('+new line');
	});

	it('renders malicious-looking highlighted source as text', () => {
		const unsafeText = '<img src=x onerror=alert(1)>';
		const row = findUnifiedRow('add');
		row.view = {
			...row.view,
			text: unsafeText,
			segments: [{ text: unsafeText, className: 'cm-code-string' }],
		};
		const { container } = renderRow(row);

		expect(container.querySelector('img')).toBeNull();
		expect(container.querySelector('.code-highlight')?.textContent).toBe(`+${unsafeText}`);
	});
});
