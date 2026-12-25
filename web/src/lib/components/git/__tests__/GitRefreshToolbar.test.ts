import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import GitRefreshToolbarTestHost from './GitRefreshToolbarTestHost.svelte';
import { GitTargetSessionController } from '$lib/git/targets/git-target-session.svelte.js';
import { GitBranchSelectorState } from '$lib/git/targets/git-branch-selector-state.svelte.js';
import { GitReviewDisplaySettingsStore } from '$lib/git/review/git-review-display-settings.svelte.js';
import * as m from '$lib/paraglide/messages.js';

vi.mock('$lib/api/git.js', () => ({
	getGitTargetCandidates: vi.fn().mockResolvedValue({ targets: [] }),
	getGitRefs: vi.fn().mockResolvedValue({ refs: [] }),
	getGitWorktrees: vi.fn().mockResolvedValue({ worktrees: [] }),
}));

async function target(): Promise<GitTargetSessionController> {
	const controller = new GitTargetSessionController({
		kind: 'git-compare',
		createBranchSelector: () => new GitBranchSelectorState(),
		invalidationVersion: () => 0,
		canChangeTarget: () => true,
		onTargetChanged: () => undefined,
	});
	controller.setProjectState({
		kind: 'available',
		project: {
			target: { kind: 'chat' as const, chatId: 'chat', projectPath: '/workspace/project' },
			chatId: 'chat',
			projectPath: '/workspace/project',
			effectiveProjectKey: '/workspace/project',
		},
	});
	controller.setPresentationVisible(true);
	await controller.activate();
	return controller;
}

function follows(before: Element, after: Element): boolean {
	return Boolean(before.compareDocumentPosition(after) & Node.DOCUMENT_POSITION_FOLLOWING);
}

afterEach(cleanup);

describe('GitRefreshToolbar', () => {
	it('keeps refresh labelled and ordered between the target selector and the actions menu', async () => {
		const { container } = render(GitRefreshToolbarTestHost, {
			props: {
				target: await target(),
				presentation: 'mobile',
			},
		});
		const toolbar = container.querySelector('[data-git-surface-toolbar]');
		const refresh = screen.getByRole('button', { name: m.git_header_refresh() });
		const projectSelector = container.querySelector('[data-git-project-selector]');
		const menuTrigger = screen.getByRole('button', { name: m.git_more_actions() });
		const close = screen.getByRole('button', { name: m.workspace_close_view() });

		expect(refresh.getAttribute('data-surface-action-id')).toBe('refresh');
		expect(refresh.getAttribute('title')).toBe(m.git_header_refresh());
		expect(projectSelector && follows(projectSelector, refresh)).toBe(true);
		expect(follows(refresh, menuTrigger)).toBe(true);
		expect(follows(menuTrigger, close)).toBe(true);
		expect(toolbar?.lastElementChild).toBe(close);
	});

	it('omits the close button on desktop presentations', async () => {
		render(GitRefreshToolbarTestHost, {
			props: { target: await target(), presentation: 'window-main' },
		});
		expect(screen.queryByRole('button', { name: m.workspace_close_view() })).toBeNull();
	});

	it('disables refresh and blocks its action while refreshing, then re-enables it', async () => {
		const controller = await target();
		const onRefresh = vi.fn();
		const view = render(GitRefreshToolbarTestHost, {
			props: {
				target: controller,
				presentation: 'window-main',
				refreshing: true,
				onRefresh,
			},
		});
		const busyRefresh = screen.getByRole('button', { name: m.git_header_refresh() });
		expect(busyRefresh.hasAttribute('disabled')).toBe(true);
		expect(busyRefresh.getAttribute('aria-busy')).toBe('true');
		await fireEvent.click(busyRefresh);
		expect(onRefresh).not.toHaveBeenCalled();

		await view.rerender({
			target: controller,
			presentation: 'window-main',
			refreshing: false,
			onRefresh,
		});
		const idleRefresh = screen.getByRole('button', { name: m.git_header_refresh() });
		expect(idleRefresh.hasAttribute('disabled')).toBe(false);
		expect(idleRefresh.getAttribute('aria-busy')).toBeNull();
		await fireEvent.click(idleRefresh);
		expect(onRefresh).toHaveBeenCalledOnce();
	});

	it('runs refresh when not refreshing and honours closeDisabled on mobile', async () => {
		const controller = await target();
		const onRefresh = vi.fn();
		const onClose = vi.fn();
		const view = render(GitRefreshToolbarTestHost, {
			props: {
				target: controller,
				presentation: 'mobile',
				refreshing: false,
				closeDisabled: true,
				onRefresh,
				onClose,
			},
		});
		const refresh = screen.getByRole('button', { name: m.git_header_refresh() });
		expect(refresh.hasAttribute('disabled')).toBe(false);
		await fireEvent.click(refresh);
		expect(onRefresh).toHaveBeenCalledOnce();

		const close = screen.getByRole('button', { name: m.workspace_close_view() });
		expect(close.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(close);
		expect(onClose).not.toHaveBeenCalled();

		await view.rerender({
			target: controller,
			presentation: 'mobile',
			refreshing: false,
			closeDisabled: false,
			onRefresh,
			onClose,
		});
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_close_view() }));
		expect(onClose).toHaveBeenCalledOnce();
	});

	it('puts diff settings into the More actions menu with labels intact', async () => {
		const reviewDisplay = new GitReviewDisplaySettingsStore();
		render(GitRefreshToolbarTestHost, {
			props: {
				target: await target(),
				presentation: 'window-main',
				reviewDisplay,
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: m.git_more_actions() }));
		expect(screen.getByText(m.git_diff_settings())).toBeTruthy();
		expect(screen.getByText(m.git_diff_font_size())).toBeTruthy();
		expect(screen.getByText(m.git_diff_mode())).toBeTruthy();
		expect(screen.getByText(m.git_diff_context_lines())).toBeTruthy();
	});
});
