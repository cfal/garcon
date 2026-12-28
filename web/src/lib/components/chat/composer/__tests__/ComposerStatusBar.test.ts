import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { tick, type ComponentProps } from 'svelte';
import { installResizeObserverHarness, ResizeObserverHarness } from '../../../shared/__tests__/resize-observer-harness';
import ComposerStatusBar from '../ComposerStatusBar.svelte';
import ComposerStatusBarWorkflowHost from './ComposerStatusBarWorkflowHost.svelte';
import type { ComposerStatusBarBranchControls } from '../composer-status-bar-types.js';
import type { GitQuickSummaryReady } from '$lib/api/git.js';

const NAME_ASC = { key: 'name', direction: 'asc' } as const;
const ALL_ITEMS = { projectPath: true, gitBranch: true, commit: true, discoverGit: false };

function refsFromNames(names: string[]) {
	return names.map((name) => ({
		name,
		ref: `refs/heads/${name}`,
		kind: 'local-branch' as const,
		updatedAt: null,
		isCurrent: name === 'main',
	}));
}

function summary(overrides: Partial<GitQuickSummaryReady> = {}): GitQuickSummaryReady {
	return {
		status: 'ready',
		project: '/project',
		branch: 'main',
		hasChanges: true,
		hasUntracked: true,
		diffStats: { additions: 3, deletions: 1 },
		...overrides,
	};
}

function renderBar(overrides: Partial<ComponentProps<typeof ComposerStatusBar>> = {}) {
	return render(ComposerStatusBar, {
		chatMaxWidth: 'medium',
		items: { ...ALL_ITEMS },
		projectPath: '/project',
		summary: summary(),
		isRefreshing: false,
		onCommit: vi.fn(),
		...overrides,
	});
}

function branchControls(
	overrides: Partial<ComposerStatusBarBranchControls> = {},
): ComposerStatusBarBranchControls {
	return {
		refs: refsFromNames(['main', 'feature/bar']),
		sort: NAME_ASC,
		isOpen: false,
		isLoading: false,
		onToggle: vi.fn(),
		onClose: vi.fn(),
		onCreateBranch: vi.fn(),
		onSwitchBranch: vi.fn(),
		onSortRefs: vi.fn(),
		...overrides,
	};
}

describe('ComposerStatusBar', () => {
	let restoreObserver: () => void;
	beforeAll(() => {
		restoreObserver = installResizeObserverHarness();
	});
	afterAll(() => restoreObserver());
	afterEach(() => {
		cleanup();
		vi.useRealTimers();
	});

	it.each(Array.from({ length: 8 }, (_, mask) => mask))(
		'renders only included items (%i)',
		(mask) => {
			const items = {
				projectPath: Boolean(mask & 1),
				gitBranch: Boolean(mask & 2),
				commit: Boolean(mask & 4),
				discoverGit: false,
			};
			renderBar({ items });
			expect(Boolean(screen.queryByRole('button', { name: 'Change project path: /project' }))).toBe(
				items.projectPath,
			);
			expect(Boolean(screen.queryByText('main'))).toBe(items.gitBranch);
			expect(Boolean(screen.queryByRole('button', { name: /^Commit/ }))).toBe(items.commit);
			expect(screen.getByRole('status')).toBeTruthy();
		},
	);

	it('hides Commit and Stop while a processing panel is hidden', async () => {
		const processing = { isVisible: false, status: null, onAbort: vi.fn() };
		const { rerender } = renderBar({ processing });
		expect(screen.queryByRole('button', { name: /^Commit/ })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();

		await rerender({ processing: { ...processing, isVisible: true } });
		expect(screen.getByRole('button', { name: /^Commit/ })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
	});

	it('removes Stop and collapses the empty action group while stopping without agents', async () => {
		const onAbort = vi.fn();
		const processing = { isVisible: true, status: null, onAbort };
		const { rerender } = renderBar({ items: { ...ALL_ITEMS, commit: false }, processing });
		const stop = screen.getByRole('button', { name: 'Stop' });
		const group = stop.parentElement;
		await fireEvent.click(stop);
		expect(onAbort).toHaveBeenCalledOnce();
		await rerender({
			processing: { ...processing, status: { text: 'Stopping', canInterrupt: false } },
		});
		expect(screen.getByText('Stopping...')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
		expect(group?.matches(':empty')).toBe(true);
		expect(group?.classList.contains('empty:hidden')).toBe(true);
	});

	it('keeps Git discovery out of the layout while the folder is available', async () => {
		const { rerender } = renderBar({
			items: { projectPath: true, gitBranch: false, commit: false, discoverGit: true },
			summary: null,
			isRefreshing: true,
			ownsComposer: false,
		});
		const row = screen.getByRole('status');
		expect(row.parentElement?.className).not.toContain('-mb-');
		expect(row.getAttribute('aria-busy')).toBe('true');
		expect(screen.getByText('Loading Git status...').classList).toContain('sr-only');
		const path = screen.getByRole('button', { name: 'Change project path: /project' });
		expect([...row.querySelectorAll('svg')].every((icon) => path.contains(icon))).toBe(true);
		await rerender({ lastError: 'Unavailable' });
		expect(row.getAttribute('aria-busy')).toBe('false');
		expect(screen.queryByText('Loading Git status...')).toBeNull();
	});

	const baseSpacing = 'pb-[max(calc(var(--spacing)*2),var(--desktop-safe-area-inset-bottom,0px))]';
	const wideSpacing = 'lg:pb-[max(calc(var(--spacing)*4),var(--desktop-safe-area-inset-bottom,0px))]';
	it.each([
		{ ownsComposer: false, chatMaxWidth: 'none', expected: [baseSpacing], absent: [wideSpacing] },
		{ ownsComposer: false, chatMaxWidth: 'medium', expected: [baseSpacing, wideSpacing], absent: [] },
		{ ownsComposer: true, chatMaxWidth: 'none', expected: [], absent: [baseSpacing, wideSpacing] },
		{ ownsComposer: true, chatMaxWidth: 'medium', expected: [], absent: [baseSpacing, wideSpacing] },
	] as const)(
		'applies non-focused quick tray bottom spacing for ownsComposer=$ownsComposer chatMaxWidth=$chatMaxWidth',
		({ ownsComposer, chatMaxWidth, expected, absent }) => {
			const { container } = renderBar({ chatMaxWidth, ownsComposer });
			const dock = container.querySelector('[data-conversation-panel-status-dock]');
			expect(dock).not.toBeNull();
			for (const className of expected) expect(dock!.classList.contains(className)).toBe(true);
			for (const className of absent) expect(dock!.classList.contains(className)).toBe(false);
		},
	);

	it('keeps the processing announcement when the spinner no longer fits', async () => {
		renderBar({ processing: { isVisible: true, status: null, onAbort: vi.fn() } });
		const row = screen.getByRole('status');
		ResizeObserverHarness.emit(row, 103.99);
		await tick();
		const spinner = row.querySelector('[data-slot="loading-status-spinner"]')!;
		expect(spinner.parentElement?.classList).toContain('sr-only');
		expect(row.textContent).toContain('Thinking...');
		ResizeObserverHarness.emit(row, 104);
		await tick();
		expect(spinner.parentElement?.classList).not.toContain('sr-only');
		expect(row.textContent).toContain('Thinking...');

		const ruler = row.querySelector('[inert] > span')!;
		ResizeObserverHarness.emit(ruler, 24);
		await tick();
		expect(spinner.parentElement?.classList).toContain('sr-only');
		ResizeObserverHarness.emit(ruler, 0);
		await tick();
		expect(spinner.parentElement?.classList).toContain('sr-only');
	});

	it('returns focus to Commit when it leaves an open overflow menu', async () => {
		renderBar();
		const row = screen.getByRole('status');
		const commit = () => screen.getByRole('button', { name: /^Commit/ });
		commit().focus();
		ResizeObserverHarness.emit(row, 71.99);
		const more = await screen.findByRole('button', { name: 'More tray actions' });
		await waitFor(() => expect(document.activeElement).toBe(more));
		await fireEvent.click(more);
		const items = await screen.findAllByRole('menuitem');
		expect(items.map((item) => item.dataset.composerControl)).toEqual(['path', 'branch', 'commit']);
		expect(items[0].getAttribute('aria-disabled')).toBe('true');
		expect(items[1].getAttribute('aria-disabled')).toBe('true');
		items[2].focus();
		ResizeObserverHarness.emit(row, 72);
		await waitFor(() => expect(document.activeElement).toBe(commit()));
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(more.isConnected).toBe(true);
	});

	it('does not announce a path-only bar as waiting for Git', () => {
		renderBar({
			items: { projectPath: true, gitBranch: false, commit: false, discoverGit: false },
			projectPath: '/plain-folder',
			summary: null,
			isRefreshing: true,
		});
		expect(screen.getByRole('status').getAttribute('aria-busy')).toBe('false');
		expect(screen.queryByRole('button', { name: /^Commit/ })).toBeNull();
	});

	it.each([null, 'Summary unavailable'])(
		'keeps the project action available before a summary (%s)',
		async (lastError) => {
			const onProjectPath = vi.fn();
			renderBar({
				projectPath: '/workspace/clients/project-a',
				onProjectPath,
				summary: null,
				isRefreshing: !lastError,
				lastError,
			});
			const button = screen.getByRole('button', {
				name: 'Change project path: /workspace/clients/project-a',
			});
			expect(button.getAttribute('title')).toBe(button.getAttribute('aria-label'));
			expect(button.getAttribute('aria-haspopup')).toBe('dialog');
			await fireEvent.click(button);
			expect(onProjectPath).toHaveBeenCalledOnce();
		},
	);

	it.each([
		['/workspace/clients/project-a', '/project-a'],
		['/workspace', 'workspace'],
		['/', '/'],
		['C:\\Users\\demo\\project-a', '\\project-a'],
		['C:\\', 'C:\\'],
		['project-a', 'project-a'],
	])('preserves the full path and final directory for %s', (projectPath, basename) => {
		const { container } = renderBar({ projectPath });
		const label = container.querySelector('[data-composer-project-path-label]');
		expect(Array.from(label?.children ?? [], (child) => child.textContent).join('')).toBe(
			projectPath,
		);
		expect(label?.lastElementChild?.textContent).toBe(basename);
		expect(
			(
				screen.getByRole('button', {
					name: `Change project path: ${projectPath}`,
				}) as HTMLButtonElement
			).disabled,
		).toBe(true);
	});

	it('updates the path and action without remounting the button', async () => {
		const onProjectPath = vi.fn();
		const view = renderBar({
			projectPath: '/project-a',
			onProjectPath,
		});
		const button = screen.getByRole('button', { name: 'Change project path: /project-a' });
		const nextAction = vi.fn();
		await view.rerender({ projectPath: '/project-b', onProjectPath: nextAction });
		expect(screen.getByRole('button', { name: 'Change project path: /project-b' })).toBe(button);
		await fireEvent.click(button);
		expect(nextAction).toHaveBeenCalledOnce();
		expect(onProjectPath).not.toHaveBeenCalled();
	});

	it('keeps Commit available and right-aligned before the first summary', () => {
		const { container } = renderBar({ summary: null, isRefreshing: true });

		const bar = screen.getByRole('status');
		expect(bar.getAttribute('data-slot')).toBe('chat-git-status');
		expect(bar.getAttribute('aria-busy')).toBe('true');
		expect(bar.className).toContain('min-h-[58px]');
		const commit = screen.getByRole('button', { name: /^Commit/ });
		expect((commit as HTMLButtonElement).disabled).toBe(false);
		expect(commit.parentElement?.className).toContain('ml-auto');
		expect(screen.queryByTestId('commit-file-summary')).toBeNull();
		expect(container.querySelector('.animate-spin')).toBeTruthy();
	});

	it('swaps only the Git icons on a slow refresh and preserves the cached controls', async () => {
		vi.useFakeTimers();
		const { container, rerender } = renderBar({ branchSelector: branchControls(), isRefreshing: true });
		const branch = screen.getByRole('button', { name: /current ref main/i });
		const commit = screen.getByRole('button', { name: 'Commit +3 / -1' });
		const refresh = '[data-git-refresh]';
		expect(screen.getByRole('status').getAttribute('aria-busy')).toBe('true');
		await vi.advanceTimersByTimeAsync(149);
		expect(container.querySelector(refresh)).toBeNull();

		await vi.advanceTimersByTimeAsync(1);
		expect(branch.querySelector(refresh)?.classList).toContain('motion-safe:animate-spin');
		expect(commit.querySelector(refresh)?.classList).toContain('size-3.5');
		expect(screen.getByRole('button', { name: /current ref main/i })).toBe(branch);
		expect(screen.getByRole('button', { name: 'Commit +3 / -1' })).toBe(commit);
		expect(container.querySelector('[data-composer-project-path]')?.querySelector(refresh)).toBeNull();

		await rerender({ reduceMotion: true });
		expect(branch.querySelector(refresh)?.classList).not.toContain('motion-safe:animate-spin');
		await rerender({ isRefreshing: false });
		expect(container.querySelector(refresh)).toBeNull();
		expect(screen.getByRole('status').getAttribute('aria-busy')).toBe('false');
	});

	it('resets the refresh delay on chat switches and defers to errors and processing', async () => {
		vi.useFakeTimers();
		const { container, rerender } = renderBar({ identity: 'one', isRefreshing: true });
		await vi.advanceTimersByTimeAsync(100);
		await rerender({ identity: 'two' });
		await vi.advanceTimersByTimeAsync(100);
		expect(container.querySelector('[data-git-refresh]')).toBeNull();
		await vi.advanceTimersByTimeAsync(50);
		expect(container.querySelector('[data-slot="chat-git-branch"] [data-git-refresh]')).toBeTruthy();

		await rerender({ lastError: 'Unavailable' });
		expect(container.querySelector('[data-git-refresh]')).toBeNull();
		await rerender({ lastError: null, processing: { isVisible: true, status: null, onAbort: vi.fn() } });
		await vi.advanceTimersByTimeAsync(200);
		expect(container.querySelector('[data-git-refresh]')).toBeNull();
		expect(container.querySelector('[data-slot="loading-status-spinner"]')).toBeTruthy();
	});

	it('uses the dirty summary as the Commit label without separate counts', async () => {
		const onCommit = vi.fn();
		renderBar({ onCommit });

		expect(screen.getByText('main')).toBeTruthy();
		expect(screen.getByText('+3')).toBeTruthy();
		expect(within(screen.getByRole('button', { name: /^Commit/ })).getByText('/')).toBeTruthy();
		expect(screen.getByText('-1')).toBeTruthy();
		expect(screen.queryByTestId('commit-file-summary')).toBeNull();
		expect(screen.getByRole('button', { name: /^Commit/ }).textContent).toContain('+3');

		await fireEvent.click(screen.getByRole('button', { name: /Commit/ }));
		expect(onCommit).toHaveBeenCalledOnce();
	});

	it('keeps controls visible while disabling non-anchor announcements', () => {
		const { container } = renderBar({ announcementsEnabled: false });

		const bar = container.querySelector('[data-composer-status-bar]');
		expect(bar?.getAttribute('role')).toBeNull();
		expect(bar?.getAttribute('aria-live')).toBe('off');
		expect(screen.getByRole('button', { name: /Commit/ })).toBeTruthy();
	});

	it('skips zero-value summary items', () => {
		renderBar({
			summary: summary({
				hasChanges: true,
				hasUntracked: true,
				diffStats: { additions: 0, deletions: 0 },
			}),
		});

		expect(screen.getByText('New files')).toBeTruthy();
		expect(screen.queryByText('+0')).toBeNull();
		expect(screen.queryByText('-0')).toBeNull();
		expect(screen.queryByText('0 staged')).toBeNull();
		expect(screen.queryByText('•')).toBeNull();
	});

	it('renders a muted clean button that still opens Commit', () => {
		renderBar({
			summary: summary({
				hasChanges: false,
				hasUntracked: false,
				diffStats: { additions: 0, deletions: 0 },
			}),
		});

		const commit = screen.getByRole('button', { name: /^Commit/ });
		expect(commit.className).toContain('text-muted-foreground');
		expect((commit as HTMLButtonElement).disabled).toBe(false);
	});

	it('renders the shared branch selector when branch controls are provided', async () => {
		const onToggle = vi.fn();
		const onClose = vi.fn();
		const onCreateBranch = vi.fn();
		const onSwitchBranch = vi.fn();
		const onSearchRefs = vi.fn();
		const onSortRefs = vi.fn();

		renderBar({
			branchSelector: branchControls({
				refs: refsFromNames(['main', 'feature/bar', 'bugfix/login']),
				isOpen: true,
				onToggle,
				onClose,
				onCreateBranch,
				onSwitchBranch,
				onSearchRefs,
				onSortRefs,
			}),
		});

		const menuClass = document.querySelector('[data-slot="popover-content"]')?.className ?? '';
		expect(menuClass).toContain('w-[min(36rem,calc(var(--app-width,100vw)-2rem))]');

		const search = screen.getByRole('combobox', { name: 'Find a ref' });
		await fireEvent.input(search, { target: { value: 'feature' } });
		expect(screen.queryByText('Branches')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Sort by Updated, newest first' }));
		expect(onSortRefs).toHaveBeenCalledWith('updated', 'feature');
		await new Promise((resolve) => window.setTimeout(resolve, 180));
		expect(onSearchRefs).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('option', { name: /feature\/bar/ }));
		expect(onClose).toHaveBeenCalledOnce();
		expect(screen.getByRole('heading', { name: 'Switch to branch feature/bar?' })).toBeTruthy();
		expect(onSwitchBranch).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: 'Switch branch' }));
		expect(onSwitchBranch).toHaveBeenCalledWith('refs/heads/feature/bar', 'local-branch');

		await fireEvent.click(screen.getByRole('button', { name: 'Create new branch' }));
		expect(onCreateBranch).toHaveBeenCalledOnce();
		expect(onClose).toHaveBeenCalledTimes(2);
	});

	it('opens the shared branch selector from the trigger', async () => {
		const onToggle = vi.fn();
		renderBar({ branchSelector: branchControls({ onToggle }) });

		await fireEvent.click(screen.getByRole('button', { name: /current ref main/i }));

		expect(onToggle).toHaveBeenCalledOnce();
	});

	it('expands the branch control on wide screens without wrapping on narrow screens', () => {
		const longBranch = 'feature/a-long-current-branch-name';
		renderBar({
			summary: summary({ branch: longBranch }),
			branchSelector: branchControls({ refs: refsFromNames([longBranch]) }),
		});

		const trigger = screen.getByRole('button', {
			name: new RegExp(`current ref ${longBranch}`, 'i'),
		});
		const label = within(trigger).getByText(longBranch);
		expect(trigger.className).toContain('max-w-44');
		expect(trigger.className).toContain('sm:max-w-80');
		expect(label.className).toContain('max-w-32');
		expect(label.className).toContain('sm:max-w-64');
		expect(label.className).toContain('truncate');
	});

	it('widens the switch confirmation dialog while preserving narrow-screen truncation', async () => {
		const longBranch =
			'feature/some-extremely-long-branch-name-that-should-never-wrap-the-confirmation-dialog';
		renderBar({
			branchSelector: branchControls({
				refs: refsFromNames(['main', longBranch]),
				isOpen: true,
			}),
		});

		await fireEvent.click(screen.getByRole('option', { name: new RegExp(longBranch) }));

		const heading = screen.getByRole('heading', {
			name: `Switch to branch ${longBranch}?`,
		});
		const branchText = within(heading).getByText(longBranch);
		const dialogClass = heading.closest('[data-slot="dialog-content"]')?.className ?? '';
		const headerClass = heading.closest('[data-slot="dialog-header"]')?.className ?? '';
		expect(dialogClass).toContain('w-[calc(var(--app-width,100%)-2rem)]');
		expect(dialogClass).toContain('sm:max-w-2xl');
		expect(headerClass).toContain('min-w-0');
		expect(headerClass).toContain('max-w-full');
		expect(heading.className).toContain('max-w-full');
		expect(branchText.className).toContain('truncate');
	});

	it('does not auto-focus the branch search input on mobile', async () => {
		renderBar({
			isMobile: true,
			branchSelector: branchControls({ isOpen: true }),
		});

		const search = screen.getByRole('combobox', { name: 'Find a ref' });
		const createBranch = screen.getByRole('button', { name: 'Create new branch' });
		await new Promise((resolve) => window.setTimeout(resolve, 0));

		expect(document.activeElement).not.toBe(search);
		expect(search.className).toContain('text-base');
		expect(
			Boolean(createBranch.compareDocumentPosition(search) & Node.DOCUMENT_POSITION_FOLLOWING),
		).toBe(true);
	});

	it('renders the Workflow action beside Agents with shared spacing and runs only its own callback', async () => {
		const onOwningRun = vi.fn();
		const onAgents = vi.fn();
		render(ComposerStatusBarWorkflowHost, {
			agentCounts: { total: 2, running: 0 },
			owningRunId: 'run-1',
			onOwningRun,
			onAgents,
		});
		const agents = screen.getByRole('button', { name: 'Agents' });
		const workflow = screen.getByRole('button', { name: 'Workflow' });
		expect(workflow.getAttribute('data-composer-control')).toBe('workflow');
		expect(workflow.hasAttribute('data-owning-run-trigger')).toBe(true);
		expect(workflow.getAttribute('data-owning-run-id')).toBe('run-1');
		expect(workflow.getAttribute('title')).toBe('Workflow');
		expect(workflow.className).toContain('w-[32px]');
		expect(workflow.parentElement).toBe(agents.parentElement);
		expect(agents.compareDocumentPosition(workflow) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

		await fireEvent.click(workflow);
		expect(onOwningRun).toHaveBeenCalledOnce();
		expect(onAgents).not.toHaveBeenCalled();
		await fireEvent.click(agents);
		expect(onAgents).toHaveBeenCalledOnce();
		expect(onOwningRun).toHaveBeenCalledOnce();
	});

	it('omits the Workflow action when the chat has no owning run', () => {
		render(ComposerStatusBarWorkflowHost, {
			agentCounts: { total: 1, running: 0 },
			owningRunId: null,
		});
		expect(screen.getByRole('button', { name: 'Agents' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
		expect(document.querySelector('[data-owning-run-trigger]')).toBeNull();
	});

	it('folds Workflow before Agents and keeps both reachable from overflow', async () => {
		const onOwningRun = vi.fn();
		const onAgents = vi.fn();
		render(ComposerStatusBarWorkflowHost, {
			items: { projectPath: false, gitBranch: false, commit: true, discoverGit: false },
			agentCounts: { total: 1, running: 0 },
			owningRunId: 'run-9',
			onOwningRun,
			onAgents,
		});
		const row = screen.getByRole('status');
		ResizeObserverHarness.emit(row, 104);
		await tick();
		expect(screen.queryByRole('button', { name: 'Workflow' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Agents' })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: /More tray actions/ }));
		const items = await screen.findAllByRole('menuitem');
		expect(items.map((item) => item.dataset.composerControl)).toEqual(['workflow', 'commit']);
		expect(items[0]?.getAttribute('data-owning-run-id')).toBe('run-9');
		expect(items[0]?.textContent).toContain('Workflow');
		await fireEvent.click(items[0]!);
		await waitFor(() => expect(onOwningRun).toHaveBeenCalledOnce());

		ResizeObserverHarness.emit(row, 71.99);
		await tick();
		expect(screen.queryByRole('button', { name: 'Agents' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /More tray actions/ }));
		const narrowItems = await screen.findAllByRole('menuitem');
		const agentsItem = narrowItems.find((item) => item.dataset.composerControl === 'agents');
		const workflowItem = narrowItems.find((item) => item.dataset.composerControl === 'workflow');
		expect(agentsItem).toBeTruthy();
		expect(workflowItem).toBeTruthy();
		await fireEvent.click(agentsItem!);
		await waitFor(() => expect(onAgents).toHaveBeenCalledOnce());
		expect(onOwningRun).toHaveBeenCalledOnce();
	});

	it('renders the Workflow action on mobile with icon sizing and direct activation', async () => {
		const onOwningRun = vi.fn();
		render(ComposerStatusBarWorkflowHost, {
			owningRunId: 'run-mobile',
			isMobile: true,
			onOwningRun,
		});
		const workflow = screen.getByRole('button', { name: 'Workflow' });
		expect(workflow.className).toContain('w-[32px]');
		await fireEvent.click(workflow);
		expect(onOwningRun).toHaveBeenCalledOnce();
	});
});
