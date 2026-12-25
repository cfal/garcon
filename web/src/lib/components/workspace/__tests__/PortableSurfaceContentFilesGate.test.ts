import { cleanup, render } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';
import { FileTreeStore } from '$lib/files/tree/file-tree.svelte.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import { portableSingletonDescriptor } from '$lib/workspace/surface-types.js';
import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
import PortableSurfaceContent from '../PortableSurfaceContent.svelte';
import * as m from '$lib/paraglide/messages.js';
import { portableFilesGateState } from './portable-files-gate-test-state.svelte.js';

const harness = vi.hoisted(() => ({
	pendingChunk: new Promise<never>(() => {}),
	tree: null as unknown,
}));

vi.mock('$lib/utils/lazy-renderer.js', () => ({
	lazyRenderer:
		<T,>(_load: () => Promise<{ default: T }>) =>
		(): Promise<T> =>
			harness.pendingChunk,
}));

vi.mock('$lib/context', async () => {
	const { portableFilesGateState } = await import('./portable-files-gate-test-state.svelte.js');
	return {
		getChatSessions: () => ({}),
		getTicketSourceNavigation: () => ({}),
		getAuth: () => ({}),
		getRemoteSettings: () => ({}),
		getFileSessions: () => ({}),
		getSingletonSurfaces: () => ({ files: () => ({ tree: harness.tree, serviceNotice: null }) }),
		getWorkspaceContext: () => ({
			get filesProjectState() {
				return portableFilesGateState.filesProjectState;
			},
			currentTarget: null,
		}),
		getWorkspaceCoordinator: () => ({
			isSurfaceCloseBlocked: () => false,
			closeSurface: async () => true,
			retryPresentation: async () => {},
		}),
		getProjectResolution: () => ({
			retain: () => ({ retry: async () => {}, release: () => {} }),
		}),
	};
});

afterEach(() => {
	cleanup();
	portableFilesGateState.filesProjectState = null;
});

const sharedProjectPath = '/shared-project';
const onAppendToChatDraft: ChatDraftAppend = () => 'unavailable';

function availableOn(executorId: string): WorkspaceProjectState {
	return {
		kind: 'available',
		project: {
			target: { kind: 'chat', chatId: `chat-${executorId}`, projectPath: sharedProjectPath },
			chatId: `chat-${executorId}`,
			projectPath: sharedProjectPath,
			effectiveProjectKey: sharedProjectPath,
			executorId,
		},
	};
}

describe('PortableSurfaceContent files loading gate', () => {
	it.each([
		['window-main', 'executor-a', 'executor-b'],
		['window-main', 'executor-b', 'executor-a'],
		['mobile', 'executor-a', 'executor-b'],
		['mobile', 'executor-b', 'executor-a'],
	] as const)(
		'in %s presentation hides and blocks the loading state from %s until the %s tree is ready',
		async (presentation, fromExecutorId, toExecutorId) => {
			const tree = new FileTreeStore();
			harness.tree = tree;
			tree.setProjectState(availableOn(fromExecutorId));
			portableFilesGateState.filesProjectState = availableOn(fromExecutorId);

			const view = render(PortableSurfaceContent, {
				surface: portableSingletonDescriptor('files'),
				presentation,
				visible: true,
				onAppendToChatDraft,
				frameBridge: new SurfaceFrameBridge(),
			});
			const loadingStatus = view.container.querySelector('[role="status"]');
			expect(loadingStatus?.textContent).toContain(m.filetree_loading());
			let gateRoot: HTMLElement | null = loadingStatus?.parentElement ?? null;
			while (gateRoot && !gateRoot.hasAttribute('aria-busy')) gateRoot = gateRoot.parentElement;
			expect(gateRoot).not.toBeNull();
			const layer = gateRoot!.firstElementChild as HTMLElement;

			expect(gateRoot!.getAttribute('aria-busy')).toBe('false');
			expect(layer.hasAttribute('inert')).toBe(false);
			expect(layer.classList.contains('invisible')).toBe(false);

			portableFilesGateState.filesProjectState = availableOn(toExecutorId);
			await tick();
			expect(tree.executorId).toBe(fromExecutorId);
			expect(gateRoot!.getAttribute('aria-busy')).toBe('true');
			expect(layer.hasAttribute('inert')).toBe(true);
			expect(layer.classList.contains('invisible')).toBe(true);
			expect(layer.getAttribute('aria-hidden')).toBe('true');

			tree.setProjectState(availableOn(toExecutorId));
			await tick();
			expect(tree.executorId).toBe(toExecutorId);
			expect(gateRoot!.getAttribute('aria-busy')).toBe('false');
			expect(layer.hasAttribute('inert')).toBe(false);
			expect(layer.classList.contains('invisible')).toBe(false);
		},
	);
});
