import { cleanup, render } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { FileTreeResponse } from '$shared/file-contracts';
import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';
import { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import { createGitSurfaceTestDeps } from '$lib/git/__tests__/git-surface-test-deps.js';
import { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
import { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
import { unusedSingletonFactories } from '$lib/app/__tests__/unused-singleton-factories';
import { createMemoryFileDraftRepository } from '$lib/files/persistence/file-draft-repository.js';
import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import FilesPanelTestHost from './FilesPanelTestHost.svelte';
import { setFilesPanelTestContext } from './files-panel-test-context.js';

afterEach(cleanup);

const sharedProjectPath = '/shared-project';
const sharedEffectiveKey = '/shared-project';

function availableOn(executorId: string): WorkspaceProjectState {
	return {
		kind: 'available',
		project: {
			target: { kind: 'chat', chatId: `chat-${executorId}`, projectPath: sharedProjectPath },
			chatId: `chat-${executorId}`,
			projectPath: sharedProjectPath,
			effectiveProjectKey: sharedEffectiveKey,
			executorId,
		},
	};
}

function resolvingOn(executorId: string): WorkspaceProjectState {
	return {
		kind: 'resolving',
		context: {
			target: { kind: 'chat', chatId: `chat-${executorId}`, projectPath: sharedProjectPath },
			chatId: `chat-${executorId}`,
			projectPath: sharedProjectPath,
			executorId,
		},
	};
}

function treeResponse(executorId: string): FileTreeResponse {
	const fileName = `${executorId}-entry.txt`;
	return {
		fileRootPath: sharedProjectPath,
		homeDirectory: null,
		directory: {
			path: sharedProjectPath,
			relativePath: '',
			parentPath: null,
			breadcrumbs: [],
		},
		entries: [
			{
				name: fileName,
				path: `${sharedProjectPath}/${fileName}`,
				relativePath: fileName,
				type: 'file',
				size: 1,
				modified: null,
				permissionsRwx: '644',
			},
		],
	};
}

describe('FilesPanel retained executor gating', () => {
	it.each([
		['window-main', 'local', remoteExecutor.id],
		['window-main', remoteExecutor.id, 'local'],
		['mobile', 'local', remoteExecutor.id],
		['mobile', remoteExecutor.id, 'local'],
	] as const)(
		'in %s presentation, hides and blocks %s files when switching to %s at the same project path until the new tree is ready',
		async (presentation, fromExecutorId, toExecutorId) => {
			const executors = new ExecutorsStore();
			executors.applySnapshot([
				localExecutor,
				{ ...remoteExecutor, executorServices: { ...remoteExecutor.executorServices, files: true } },
			]);
			const fileSessions = new FileSessionRegistry({
				getIsMobile: () => presentation === 'mobile',
				getDefaultPlacement: () => ({ type: 'dialog' }),
				getEditorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
				getPlacement: () => ({ placeFileSession: vi.fn(), focusFileSession: vi.fn() }),
				draftRepository: createMemoryFileDraftRepository(),
				deploymentId: 'deployment',
			});
			const gitSurfaceDeps = createGitSurfaceTestDeps();
			const singletonSurfaces = new SingletonSurfaceRegistry({
				...unusedSingletonFactories,
				...gitSurfaceDeps,
				createCommit: () => new CommitController(gitSurfaceDeps),
				createPullRequests: () => new PullRequestsStore(),
			});
			setFilesPanelTestContext({ fileSessions, singletonSurfaces, notifications: new NotificationsStore(), executors });

			const controller = singletonSurfaces.files();
			controller.setProjectState(availableOn(fromExecutorId));
			controller.tree.navigation = { kind: 'ready', response: treeResponse(fromExecutorId) };
			expect(controller.tree.executorId).toBe(fromExecutorId);

			const view = render(FilesPanelTestHost, { presentation, projectState: availableOn(fromExecutorId) });
			const treeRoot = view.container.querySelector('[data-file-tree-root]');
			expect(treeRoot).not.toBeNull();
			const gateRoot = treeRoot?.querySelector<HTMLElement>('[aria-busy]') ?? null;
			expect(gateRoot, view.container.innerHTML.slice(0, 600)).not.toBeNull();
			const layer = gateRoot!.firstElementChild as HTMLElement;
			expect(gateRoot!.getAttribute('aria-busy')).toBe('false');
			expect(layer.hasAttribute('inert')).toBe(false);
			expect(layer.classList.contains('invisible')).toBe(false);
			expect(view.container.textContent).toContain(`${fromExecutorId}-entry.txt`);

			await view.rerender({ projectState: availableOn(toExecutorId) });
			await tick();
			expect(controller.tree.executorId).toBe(fromExecutorId);
			expect(gateRoot!.getAttribute('aria-busy')).toBe('true');
			expect(layer.hasAttribute('inert')).toBe(true);
			expect(layer.classList.contains('invisible')).toBe(true);
			expect(layer.getAttribute('aria-hidden')).toBe('true');

			await view.rerender({ projectState: resolvingOn(toExecutorId) });
			await tick();
			expect(layer.hasAttribute('inert')).toBe(true);
			expect(layer.classList.contains('invisible')).toBe(true);

			controller.setProjectState(availableOn(toExecutorId));
			controller.tree.navigation = { kind: 'ready', response: treeResponse(toExecutorId) };
			await view.rerender({ projectState: availableOn(toExecutorId) });
			await tick();
			expect(controller.tree.executorId).toBe(toExecutorId);
			expect(gateRoot!.getAttribute('aria-busy')).toBe('false');
			expect(layer.hasAttribute('inert')).toBe(false);
			expect(layer.classList.contains('invisible')).toBe(false);
			expect(view.container.textContent).toContain(`${toExecutorId}-entry.txt`);
			expect(view.container.textContent).not.toContain(`${fromExecutorId}-entry.txt`);
		},
	);
});
