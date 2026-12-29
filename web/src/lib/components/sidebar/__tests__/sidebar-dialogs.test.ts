import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import SidebarTagDialog from '../SidebarTagDialog.svelte';
import ChatProjectPathDialog from '$lib/components/chat/__tests__/ChatProjectPathDialogTestHost.svelte';
import { ApiError } from '$lib/api/client';
import * as chatsApi from '$lib/api/chats';
import * as gitApi from '$lib/api/git';
import type { GitWorktreeItem } from '$lib/api/git';
import { localExecutor, remoteExecutor, localScope } from '$lib/executors/__tests__/fixtures';
import { tick } from 'svelte';

vi.mock('$lib/api/chats', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/chats')>();
	return {
		...actual,
		validateStart: vi.fn(),
	};
});

vi.mock('$lib/api/git', () => ({
	getGitWorktrees: vi.fn(),
	gitCreateWorktree: vi.fn(),
}));

interface RenderedDialog {
	unmount: () => void;
}

async function unmountDialog(rendered: RenderedDialog): Promise<void> {
	vi.useFakeTimers();
	try {
		rendered.unmount();
		await vi.runAllTimersAsync();
	} finally {
		vi.useRealTimers();
	}
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((res) => {
		resolve = res;
	});
	return { promise, resolve };
}

function makeWorktree(path: string, branch: string, isCurrent = false): GitWorktreeItem {
	return {
		name: branch,
		path,
		branch,
		isCurrent,
		isMain: branch === 'main',
		isPathMissing: false,
		lastModifiedAt: null,
	};
}

describe('Sidebar dialogs', () => {
	it.each([
		{ reusedPanel: false, worktreeDetour: false },
		{ reusedPanel: true, worktreeDetour: false },
		{ reusedPanel: false, worktreeDetour: true },
		{ reusedPanel: true, worktreeDetour: true },
	])(
		'restores focus only in the originating chat (reused: $reusedPanel, worktree detour: $worktreeDetour)',
		async ({ reusedPanel, worktreeDetour }) => {
			vi.useFakeTimers();
			vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
			vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
				...localScope,
				worktrees: [makeWorktree('/workspace/project-feature', 'feature')],
			});
			const panel = document.createElement('div');
			panel.dataset.conversationPanel = 'synthetic-surface';
			panel.dataset.conversationPanelChatId = 'chat-1';
			const viewport = document.createElement('div');
			viewport.dataset.chatScrollViewport = 'true';
			viewport.tabIndex = -1;
			const trigger = document.createElement('button');
			panel.append(viewport, trigger);
			document.body.append(panel);
			trigger.focus();
			const rendered = render(ChatProjectPathDialog, {
				projectPathDialog: {
					chatId: 'chat-1',
					chatTitle: 'Synthetic project',
					status: 'running',
					agentOwnershipEpoch: 'epoch-1',
					currentProjectPath: '/workspace/project',
				},
				projectBasePath: '/workspace',
				isMobile: false,
				onClose: vi.fn(),
				onConfirm: vi.fn(),
			});
			try {
				await vi.advanceTimersByTimeAsync(250);
				if (worktreeDetour) {
					await fireEvent.click(
						screen.getByRole('button', { name: 'Select a different worktree' }),
					);
					await screen.findByRole('dialog', { name: 'Select worktree' });
					await vi.advanceTimersByTimeAsync(250);
					await fireEvent.click(screen.getByRole('option', { name: /feature/ }));
					await vi.advanceTimersByTimeAsync(250);
					expect(screen.getByRole('textbox', { name: /new path/i })).toHaveProperty(
						'value',
						'/workspace/project-feature',
					);
				}
				trigger.remove();
				if (reusedPanel) panel.dataset.conversationPanelChatId = 'chat-2';
				await rendered.rerender({ projectPathDialog: null });
				await vi.advanceTimersByTimeAsync(250);
				expect(document.activeElement === viewport).toBe(!reusedPanel);
			} finally {
				rendered.unmount();
				panel.remove();
				await vi.runAllTimersAsync();
				vi.useRealTimers();
			}
		},
	);

	it('revalidates the unchanged chat path after replacement and dialog reopening', async () => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart)
			.mockReset()
			.mockResolvedValueOnce({ valid: true, isGitRepo: false })
			.mockResolvedValue({ valid: false, errorCode: 'outside_base_dir' });
		const executors = [localExecutor, remoteExecutor];
		const projectPathDialog = {
			chatId: 'chat-1',
			chatTitle: 'Synthetic project',
			executorId: remoteExecutor.id,
			status: 'running' as const,
			agentOwnershipEpoch: 'epoch-1',
			currentProjectPath: '/worker/project',
		};
		const rendered = render(ChatProjectPathDialog, {
			executors,
			projectPathDialog,
			projectBasePath: '/local',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
		});
		try {
			await tick();
			await vi.advanceTimersByTimeAsync(250);
			expect(chatsApi.validateStart).toHaveBeenCalledTimes(1);
			await rendered.rerender({
				executors: [
					localExecutor,
					{
						...remoteExecutor,
						instanceId: 'narrower',
						projectBasePath: '/worker/project/narrow',
					},
				],
			});
			await vi.advanceTimersByTimeAsync(250);
			await tick();
			expect(screen.getByText('Path is outside the allowed base directory.')).toBeTruthy();
			expect(screen.getByRole('textbox', { name: /new path/i })).toHaveProperty(
				'value',
				'/worker/project',
			);
			await rendered.rerender({
				executors: [
					{ ...localExecutor, instanceId: 'unrelated' },
					{
						...remoteExecutor,
						instanceId: 'narrower',
						projectBasePath: '/worker/project/narrow',
					},
				],
			});
			await vi.advanceTimersByTimeAsync(250);
			expect(screen.getByText('Path is outside the allowed base directory.')).toBeTruthy();
			expect(chatsApi.validateStart).toHaveBeenCalledTimes(2);
			await rendered.rerender({ projectPathDialog: null });
			await vi.advanceTimersByTimeAsync(250);
			expect(chatsApi.validateStart).toHaveBeenCalledTimes(2);
			await rendered.rerender({ projectPathDialog });
			await vi.advanceTimersByTimeAsync(250);
			await tick();
			expect(screen.getByText('Path is outside the allowed base directory.')).toBeTruthy();
			expect(chatsApi.validateStart).toHaveBeenCalledTimes(3);
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('constrains long chat titles in the project path dialog header', async () => {
		const longTitle = 'A'.repeat(500);
		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: longTitle,
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
		});

		try {
			const title = screen.getByText(longTitle);
			const header = title.closest('[data-slot="dialog-header"]');
			const content = title.closest('[data-slot="dialog-content"]');

			expect(title.className).toContain('truncate');
			expect(title.className).toContain('max-w-full');
			expect(header?.className).toContain('min-w-0');
			expect(header?.className).toContain('overflow-hidden');
			expect(content?.className).toContain('overflow-hidden');
			expect(screen.getByRole('textbox', { name: /new path/i })).toBeTruthy();
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('submits a validated project path and keeps server errors inline', async () => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		const onClose = vi.fn();
		const onConfirm = vi
			.fn()
			.mockRejectedValueOnce(new ApiError(409, 'busy', 'CHAT_NOT_IDLE'))
			.mockResolvedValueOnce(undefined);

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose,
			onConfirm,
		});

		try {
			const input = screen.getByRole('textbox', { name: /new path/i });
			await fireEvent.input(input, { target: { value: '/workspace/repo-worktree' } });
			await vi.advanceTimersByTimeAsync(250);

			await waitFor(() => {
				expect(chatsApi.validateStart).toHaveBeenCalledWith(
					'/workspace/repo-worktree',
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});

			const updateButton = await screen.findByRole('button', { name: 'Update path' });
			await fireEvent.click(updateButton);

			await screen.findByText(/wait for the active turn/i);
			expect(onClose).not.toHaveBeenCalled();
			expect(onConfirm).toHaveBeenCalledWith(
				expect.objectContaining({ chatId: 'chat-1', agentOwnershipEpoch: 'epoch-1' }),
				'/workspace/repo-worktree',
			);

			await fireEvent.click(updateButton);
			await waitFor(() => {
				expect(onClose).toHaveBeenCalledTimes(1);
			});
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('leaves Enter in the project path dialog to an active input method', async () => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		const onConfirm = vi.fn();
		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm,
		});
		try {
			const input = screen.getByRole('textbox', { name: /new path/i });
			await fireEvent.input(input, { target: { value: '/workspace/repo-worktree' } });
			await vi.advanceTimersByTimeAsync(250);
			await waitFor(() => expect(chatsApi.validateStart).toHaveBeenCalled());
			await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
			await fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 });
			expect(onConfirm).not.toHaveBeenCalled();
			await fireEvent.keyDown(input, { key: 'Enter' });
			await vi.waitFor(() =>
				expect(onConfirm).toHaveBeenCalledWith(
					expect.objectContaining({ chatId: 'chat-1', agentOwnershipEpoch: 'epoch-1' }),
					'/workspace/repo-worktree',
				),
			);
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('applies pinned project paths in the project path dialog', async () => {
		vi.useFakeTimers();
		const pinnedPath = '/workspace/pinned-repo';
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			pinnedProjectPaths: [pinnedPath],
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
		});

		try {
			await fireEvent.click(screen.getByRole('button', { name: pinnedPath }));

			expect((screen.getByRole('textbox', { name: /new path/i }) as HTMLInputElement).value).toBe(
				pinnedPath,
			);

			await vi.advanceTimersByTimeAsync(250);
			await waitFor(() => {
				expect(chatsApi.validateStart).toHaveBeenCalledWith(
					pinnedPath,
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('selects a worktree in the project path dialog without applying until update', async () => {
		vi.useFakeTimers();
		const selectedPath = '/workspace/repo-feature';
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			...localScope,
			worktrees: [
				makeWorktree('/workspace/repo', 'main', true),
				makeWorktree(selectedPath, 'feature'),
			],
		});
		const onConfirm = vi.fn();

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm,
		});

		try {
			await vi.advanceTimersByTimeAsync(250);
			const selectWorktree = await screen.findByRole('button', {
				name: 'Select a different worktree',
			});
			await fireEvent.click(selectWorktree);

			const worktreeDialog = await screen.findByRole('dialog', { name: 'Select worktree' });
			expect(worktreeDialog).toBeTruthy();
			expect(gitApi.getGitWorktrees).toHaveBeenCalledWith(
				{ executorId: 'local', projectPath: '/workspace/repo' },
				expect.objectContaining({ signal: expect.any(AbortSignal) }),
			);
			await fireEvent.click(await screen.findByRole('option', { name: /feature/ }));

			expect((screen.getByRole('textbox', { name: /new path/i }) as HTMLInputElement).value).toBe(
				selectedPath,
			);
			expect(onConfirm).not.toHaveBeenCalled();

			await vi.advanceTimersByTimeAsync(250);
			const updateButton = await screen.findByRole('button', { name: 'Update path' });
			await waitFor(() => {
				expect((updateButton as HTMLButtonElement).disabled).toBe(false);
			});
			await fireEvent.click(updateButton);

			await waitFor(() => {
				expect(onConfirm).toHaveBeenCalledWith(
					expect.objectContaining({ chatId: 'chat-1', agentOwnershipEpoch: 'epoch-1' }),
					selectedPath,
				);
			});
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('cancels a pending worktree request when its nested picker closes', async () => {
		vi.useFakeTimers();
		const request = deferred<Awaited<ReturnType<typeof gitApi.getGitWorktrees>>>();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		vi.mocked(gitApi.getGitWorktrees).mockImplementationOnce(() => request.promise);
		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
		});

		try {
			await vi.advanceTimersByTimeAsync(250);
			await fireEvent.click(
				await screen.findByRole('button', { name: 'Select a different worktree' }),
			);
			const signal = vi.mocked(gitApi.getGitWorktrees).mock.calls.at(-1)?.[1]?.signal;
			const picker = await screen.findByRole('dialog', { name: 'Select worktree' });
			await fireEvent.click(within(picker).getByRole('button', { name: 'Close' }));

			expect(signal?.aborted).toBe(true);
			expect(screen.queryByRole('dialog', { name: 'Select worktree' })).toBeNull();
			request.resolve({ ...localScope, worktrees: [makeWorktree('/workspace/stale', 'stale')] });
			await Promise.resolve();
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('hides the project path worktree link for valid non-git folders', async () => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/plain-folder',
			},
			projectBasePath: '/workspace',
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
		});

		try {
			await vi.advanceTimersByTimeAsync(250);
			await waitFor(() => {
				expect(chatsApi.validateStart).toHaveBeenCalledWith(
					'/workspace/plain-folder',
					expect.objectContaining({ signal: expect.any(AbortSignal) }),
				);
			});
			expect(screen.queryByRole('button', { name: 'Select a different worktree' })).toBeNull();
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('requests pinning the edited project path', async () => {
		vi.useFakeTimers();
		const onTogglePinnedProjectPath = vi.fn();

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			pinnedProjectPaths: [],
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
			onTogglePinnedProjectPath,
		});

		try {
			const input = screen.getByRole('textbox', { name: /new path/i });
			await fireEvent.input(input, { target: { value: '/workspace/repo-worktree' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Pin project path' }));

			expect(onTogglePinnedProjectPath).toHaveBeenCalledWith('/workspace/repo-worktree');
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('shows a loading indicator while project path pinning is pending', async () => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		const pending = deferred<void>();
		const onTogglePinnedProjectPath = vi.fn(() => pending.promise);

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			pinnedProjectPaths: [],
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
			onTogglePinnedProjectPath,
		});

		try {
			const input = screen.getByRole('textbox', { name: /new path/i }) as HTMLInputElement;
			await fireEvent.input(input, { target: { value: '/workspace/repo-worktree' } });
			await vi.advanceTimersByTimeAsync(250);
			const updateButton = screen.getByRole('button', {
				name: 'Update path',
			}) as HTMLButtonElement;
			await waitFor(() => {
				expect(updateButton.disabled).toBe(false);
			});

			const toggleButton = screen.getByRole('button', { name: 'Pin project path' });
			await fireEvent.click(toggleButton);

			const browseButton = screen.getByRole('button', {
				name: 'Browse folders',
			}) as HTMLButtonElement;
			expect(toggleButton.getAttribute('aria-busy')).toBe('true');
			expect(toggleButton.querySelector('.animate-spin')).toBeTruthy();
			expect(input.readOnly).toBe(true);
			expect(browseButton.disabled).toBe(true);
			expect(updateButton.disabled).toBe(false);

			pending.resolve();
			await waitFor(() => {
				expect(toggleButton.getAttribute('aria-busy')).toBe('false');
			});
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('requests unpinning the edited project path when it is already pinned', async () => {
		vi.useFakeTimers();
		const onTogglePinnedProjectPath = vi.fn();

		const rendered = render(ChatProjectPathDialog, {
			projectPathDialog: {
				chatId: 'chat-1',
				chatTitle: 'Feature chat',
				status: 'running' as const,
				agentOwnershipEpoch: 'epoch-1',
				currentProjectPath: '/workspace/repo',
			},
			projectBasePath: '/workspace',
			pinnedProjectPaths: ['/workspace/repo'],
			isMobile: false,
			onClose: vi.fn(),
			onConfirm: vi.fn(),
			onTogglePinnedProjectPath,
		});

		try {
			await fireEvent.click(screen.getByRole('button', { name: 'Unpin project path' }));

			expect(onTogglePinnedProjectPath).toHaveBeenCalledWith('/workspace/repo');
		} finally {
			rendered.unmount();
			await vi.runAllTimersAsync();
			vi.useRealTimers();
		}
	});

	it('includes the pending tag input when saving tags', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);

		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Folder bug hunt',
				baseTags: ['existing'],
				editingTags: ['existing'],
			},
			allKnownTags: [],
			onClose: vi.fn(),
			onSave,
		});

		try {
			const input = screen.getByRole('textbox', { name: 'Type a tag and press Enter' });
			await fireEvent.input(input, { target: { value: 'pending-tag' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

			await waitFor(() => {
				expect(onSave).toHaveBeenCalledWith('chat-1', ['existing'], ['existing', 'pending-tag']);
			});
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('retries tag confirmation without discarding the staged edit', async () => {
		const onRetryReconciliation = vi
			.fn()
			.mockRejectedValueOnce(new TypeError('Offline'))
			.mockResolvedValueOnce(undefined);
		const onSave = vi.fn().mockResolvedValue(undefined);
		const props = {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Folder bug hunt',
				baseTags: ['existing'],
				editingTags: ['existing', 'staged'],
			},
			allKnownTags: [],
			currentTags: ['existing'],
			reconciliationKind: 'durability' as const,
			onClose: vi.fn(),
			onSave,
			onRetryReconciliation,
		};
		const rendered = render(SidebarTagDialog, props);

		try {
			const input = screen.getByRole('textbox', { name: 'Type a tag and press Enter' });
			expect(input.hasAttribute('disabled')).toBe(true);
			await fireEvent.click(screen.getByRole('button', { name: 'Try confirmation again' }));
			expect(
				await screen.findByText(
					'Saved tags still could not be confirmed. Check your connection and try again.',
				),
			).toBeTruthy();

			await fireEvent.click(screen.getByRole('button', { name: 'Try confirmation again' }));
			await waitFor(() => expect(onRetryReconciliation).toHaveBeenCalledTimes(2));
			await rendered.rerender({
				...props,
				currentTags: ['saved'],
				reconciliationKind: null,
			});
			expect(screen.getByRole('button', { name: 'Remove tag staged' })).toBeTruthy();
			expect(
				screen.getByText(
					'Tags changed since this editor opened. Review the latest saved tags before saving.',
				),
			).toBeTruthy();

			await fireEvent.click(screen.getByRole('button', { name: 'Review latest tags' }));
			expect(screen.getByRole('button', { name: 'Remove tag saved' })).toBeTruthy();
			expect(screen.getByRole('button', { name: 'Remove tag staged' })).toBeTruthy();
			await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
			await waitFor(() => {
				expect(onSave).toHaveBeenCalledWith('chat-1', ['saved'], ['saved', 'staged']);
			});
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('distinguishes a required canonical tag refresh from durability confirmation', async () => {
		const onRetryReconciliation = vi.fn().mockRejectedValue(new TypeError('Offline'));
		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Folder bug hunt',
				baseTags: ['existing'],
				editingTags: ['existing', 'staged'],
			},
			allKnownTags: [],
			currentTags: ['existing'],
			reconciliationKind: 'committed-refresh',
			onClose: vi.fn(),
			onSave: vi.fn(),
			onRetryReconciliation,
		});

		try {
			expect(
				screen.getByText(
					'The tag change was saved, but the latest tags could not be loaded. Refresh them before editing again.',
				),
			).toBeTruthy();
			await fireEvent.click(screen.getByRole('button', { name: 'Refresh saved tags' }));
			expect(
				await screen.findByText(
					'Saved tags still could not be refreshed. Check your connection and try again.',
				),
			).toBeTruthy();
			expect(onRetryReconciliation).toHaveBeenCalledWith('chat-1');
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('does not present a rejected tag replacement as saved', async () => {
		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Folder bug hunt',
				baseTags: ['existing'],
				editingTags: ['existing', 'staged'],
			},
			allKnownTags: [],
			currentTags: ['existing'],
			reconciliationKind: 'conflict-refresh',
			onClose: vi.fn(),
			onSave: vi.fn(),
			onRetryReconciliation: vi.fn(),
		});

		try {
			expect(
				screen.getByText(
					'The tag change was rejected because tags changed elsewhere, but the latest tags could not be loaded. Refresh them before editing again.',
				),
			).toBeTruthy();
			expect(screen.queryByText(/tag change was saved/)).toBeNull();
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('rebases staged tag edits onto unseen canonical changes before saving', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);
		const props = {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Folder bug hunt',
				baseTags: ['ready'],
				editingTags: ['ready', 'urgent'],
			},
			allKnownTags: [],
			currentTags: ['ready'],
			onClose: vi.fn(),
			onSave,
		};
		const rendered = render(SidebarTagDialog, props);

		try {
			await rendered.rerender({ ...props, currentTags: ['approved', 'ready'] });
			const saveButton = screen.getByRole('button', { name: 'Save' });
			expect(saveButton.hasAttribute('disabled')).toBe(true);
			await fireEvent.click(saveButton);
			expect(onSave).not.toHaveBeenCalled();
			await fireEvent.click(screen.getByRole('button', { name: 'Review latest tags' }));

			expect(screen.getByRole('button', { name: 'Remove tag approved' })).toBeTruthy();
			expect(screen.getByRole('button', { name: 'Remove tag ready' })).toBeTruthy();
			expect(screen.getByRole('button', { name: 'Remove tag urgent' })).toBeTruthy();

			await fireEvent.click(saveButton);
			await waitFor(() => {
				expect(onSave).toHaveBeenCalledWith(
					'chat-1',
					['approved', 'ready'],
					['approved', 'ready', 'urgent'],
				);
			});
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('normalizes tag input with spaces to slug form', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);

		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Test chat',
				baseTags: [],
				editingTags: [],
			},
			allKnownTags: [],
			onClose: vi.fn(),
			onSave,
		});

		try {
			const input = screen.getByRole('textbox', { name: 'Type a tag and press Enter' });
			await fireEvent.input(input, { target: { value: 'hello world' } });
			await fireEvent.keyDown(input, { key: 'Enter' });

			expect(screen.getByRole('button', { name: /hello-world/ })).toBeTruthy();
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('shows quick assign section when input is empty and known tags exist', async () => {
		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Test chat',
				baseTags: [],
				editingTags: [],
			},
			allKnownTags: ['ops', 'bugs'],
			onClose: vi.fn(),
			onSave: vi.fn(),
		});

		try {
			expect(screen.getByText('ops')).toBeTruthy();
			expect(screen.getByText('bugs')).toBeTruthy();
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('clicking a quick assign tag adds it to the editing list', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);

		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Test chat',
				baseTags: [],
				editingTags: [],
			},
			allKnownTags: ['ops'],
			onClose: vi.fn(),
			onSave,
		});

		try {
			const opsTag = screen.getByText('ops');
			await fireEvent.click(opsTag);

			await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
			await waitFor(() => {
				expect(onSave).toHaveBeenCalledWith('chat-1', [], ['ops']);
			});
		} finally {
			await unmountDialog(rendered);
		}
	});

	it('prevents duplicate tags case-insensitively', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);

		const rendered = render(SidebarTagDialog, {
			tagDialog: {
				chatId: 'chat-1',
				chatTitle: 'Test chat',
				baseTags: ['ops'],
				editingTags: ['ops'],
			},
			allKnownTags: [],
			onClose: vi.fn(),
			onSave,
		});

		try {
			const input = screen.getByRole('textbox', { name: 'Type a tag and press Enter' });
			await fireEvent.input(input, { target: { value: 'OPS' } });
			await fireEvent.keyDown(input, { key: 'Enter' });

			await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
			await waitFor(() => {
				expect(onSave).toHaveBeenCalledWith('chat-1', ['ops'], ['ops']);
			});
		} finally {
			await unmountDialog(rendered);
		}
	});
});
