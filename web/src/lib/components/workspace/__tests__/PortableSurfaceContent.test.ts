import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AuthStore } from '$lib/stores/auth.svelte.js';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import type { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
import type { TerminalClientSession } from '$lib/terminal/sessions/terminal-registry-types.js';
import type { TicketSourceNavigationController } from '$lib/tickets/navigation/ticket-source-navigation-controller.js';
import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
import { UsageController } from '$lib/usage/usage-controller.svelte.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import {
	FRAME_REGISTRATION_TIMEOUT_MS,
	SurfaceFrameRegistry,
} from '$lib/workspace/surface-frame-registry.js';
import { WorkspacePresentationFrames } from '$lib/workspace/workspace-presentation-frames.svelte.js';
import {
	browserSurfaceDescriptor,
	portableSingletonDescriptor,
	type SurfaceDescriptor,
	type WorkspaceWindowId,
} from '$lib/workspace/surface-types.js';
import * as m from '$lib/paraglide/messages.js';
import { surfaceRendererTestProbe } from './surface-renderer-test-probe.js';

interface FrameTestContext {
	auth: Pick<AuthStore, 'user'>;
	sessions: Pick<ChatSessionsStore, 'orderedChats' | 'selectedChatId'>;
	files: Pick<FileSessionRegistry, 'get'>;
	remoteSettings: Pick<RemoteSettingsStore, 'snapshot'>;
	singletons: Pick<SingletonSurfaceRegistry, 'usage'>;
	frames: SurfaceFrameRegistry;
	terminals: { sessions: Record<string, Pick<TerminalClientSession, 'runtimeState'>> };
	ticketSourceNavigation: Pick<TicketSourceNavigationController, 'open'>;
	workspaceContext: Pick<WorkspaceContextStore, 'current' | 'currentTarget' | 'filesProjectState'>;
	workspace: Pick<
		WorkspaceCoordinator,
		| 'attachmentErrors'
		| 'frameVersion'
		| 'noteSurfaceFocus'
		| 'closeSurface'
		| 'isSurfaceCloseBlocked'
		| 'mobileBack'
		| 'retryPresentation'
	>;
}

const testContext = vi.hoisted(() => ({ current: null as FrameTestContext | null }));
const chunkGate = vi.hoisted(() => ({
	failures: 0,
	loads: 0,
	pending: null as Promise<never> | null,
	controllerError: false,
}));

vi.mock('$lib/context', () => ({
	getAuth: () => testContext.current?.auth,
	getChatSessions: () => testContext.current?.sessions,
	getFileSessions: () => testContext.current?.files,
	getRemoteSettings: () => testContext.current?.remoteSettings,
	getSingletonSurfaces: () => testContext.current?.singletons,
	getSurfaceFrames: () => testContext.current?.frames,
	getTerminalRegistry: () => testContext.current?.terminals,
	getTicketSourceNavigation: () => testContext.current?.ticketSourceNavigation,
	getWorkspaceContext: () => testContext.current?.workspaceContext,
	getWorkspaceCoordinator: () => testContext.current?.workspace,
}));

vi.mock('$lib/utils/lazy-renderer.js', () => ({
	lazyRenderer:
		<T,>(load: () => Promise<{ default: T }>) =>
		(): Promise<T> => {
			chunkGate.loads++;
			if (chunkGate.pending) return chunkGate.pending;
			if (chunkGate.failures > 0) {
				chunkGate.failures -= 1;
				return Promise.reject(new Error('chunk failed'));
			}
			return load().then((module) => module.default);
		},
}));

vi.mock('$lib/components/usage/UsagePanel.svelte', async () => ({
	default: (await import('./LazyPanelTestStub.svelte')).default,
}));
vi.mock('$lib/components/browser/BrowserSurface.svelte', async () => ({
	default: (await import('./LazyPanelTestStub.svelte')).default,
}));
vi.mock('$lib/components/terminal/TerminalSurface.svelte', async () => ({
	default: (await import('./LazyPanelTestStub.svelte')).default,
}));

const PortableSurfaceFrame = (await import('../PortableSurfaceFrame.svelte')).default;
const appendToChatDraft: ChatDraftAppend = () => 'unavailable';

function installContext(
	terminalSessions: Record<string, Pick<TerminalClientSession, 'runtimeState'>> = {},
) {
	const frames = new SurfaceFrameRegistry();
	const presentation = new WorkspacePresentationFrames({
		frames,
		terminals: { prepareRendererTransfer: vi.fn() },
		files: { get: () => null },
		workflows: { draft: () => null, run: () => null },
	});
	const usage = new UsageController();
	const layout = new SvelteMap([['snapshot', { blocked: false }]]);
	const context = {
		auth: { user: null },
		sessions: { orderedChats: [], selectedChatId: null },
		files: { get: () => null },
		remoteSettings: { snapshot: null },
		singletons: {
			usage: () => {
				if (chunkGate.controllerError) throw new Error('Controller unavailable');
				return usage;
			},
		},
		frames,
		terminals: { sessions: terminalSessions },
		ticketSourceNavigation: { open: vi.fn(async () => {}) },
		workspaceContext: {
			current: null,
			currentTarget: null,
			filesProjectState: { kind: 'absent' },
		},
		workspace: {
			get attachmentErrors() {
				return presentation.errors;
			},
			frameVersion: (surfaceId: string) => presentation.version(surfaceId),
			noteSurfaceFocus: vi.fn(),
			closeSurface: vi.fn(async () => true),
			isSurfaceCloseBlocked: () => layout.get('snapshot')?.blocked ?? false,
			mobileBack: vi.fn(async () => {}),
			retryPresentation: vi.fn<WorkspaceCoordinator['retryPresentation']>(async (id, host) => {
				await presentation.retry(id, host);
			}),
		},
	} satisfies FrameTestContext;
	testContext.current = context;
	return { context, presentation, layout };
}

function renderSurface(
	surface: SurfaceDescriptor,
	presentationId: WorkspaceWindowId | 'mobile',
	terminalSessions?: Record<string, Pick<TerminalClientSession, 'runtimeState'>>,
	frameBridge = new SurfaceFrameBridge(),
) {
	const { context, presentation, layout } = installContext(terminalSessions);
	const expectation = context.frames.beginTransfer(surface.id, presentationId);
	const view = render(PortableSurfaceFrame, {
		surface,
		presentation: presentationId,
		visible: true,
		style: '',
		onAppendToChatDraft: appendToChatDraft,
		frameBridge,
	});
	return {
		context,
		view,
		layout,
		frameBridge,
		settle: () => presentation.settle(expectation),
	};
}

const scenarios = [
	{
		name: 'desktop',
		presentation: 'window-main' as const,
		surface: () => portableSingletonDescriptor('usage'),
	},
	{
		name: 'mobile with a surface-owned header',
		presentation: 'mobile' as const,
		surface: () =>
			browserSurfaceDescriptor({ executorId: 'local', runtimeId: 'runtime', tabId: 'tab' }),
	},
];

describe.each(scenarios)('PortableSurfaceContent on $name', ({ presentation, surface }) => {
	beforeEach(() => {
		chunkGate.failures = 0;
		chunkGate.loads = 0;
		surfaceRendererTestProbe.reset();
	});

	afterEach(() => {
		cleanup();
		testContext.current = null;
	});

	it('renders the selected real surface branch', async () => {
		const descriptor = surface();
		const mounted = renderSurface(descriptor, presentation);

		await mounted.settle();

		const panel = await screen.findByTestId('lazy-panel-stub');
		const detach = vi.spyOn(surfaceRendererTestProbe, 'detach');
		mounted.layout.set('snapshot', { blocked: true });
		await tick();
		expect(chunkGate.loads).toBe(1);
		expect(screen.getByTestId('lazy-panel-stub')).toBe(panel);
		expect(detach).not.toHaveBeenCalled();
	});

	it('shows failure, closes, and retries the chunk', async () => {
		chunkGate.failures = 1;
		const descriptor = surface();
		const mounted = renderSurface(descriptor, presentation);
		const settling = mounted.settle();

		expect(await screen.findByText(m.lazy_content_load_failed())).toBeTruthy();
		await settling;
		mounted.layout.set('snapshot', { blocked: true });
		await tick();
		expect(chunkGate.loads).toBe(1);
		expect(screen.getByText(m.lazy_content_load_failed())).toBeTruthy();
		expect(screen.getByRole('button', { name: m.workspace_close_view() })).toHaveProperty(
			'disabled',
			true,
		);
		mounted.layout.set('snapshot', { blocked: false });
		await tick();
		expect(screen.getByRole('button', { name: m.workspace_close_view() })).toHaveProperty(
			'disabled',
			false,
		);
		expect(screen.getByRole('button', { name: m.common_reload_application() })).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_close_view() }));
		expect(mounted.context.workspace.closeSurface).toHaveBeenCalledWith(descriptor.id);

		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByTestId('lazy-panel-stub')).toBeTruthy();
	});
});

describe('PortableSurfaceContent renderer activation timeout', () => {
	beforeEach(() => {
		chunkGate.failures = 1;
		surfaceRendererTestProbe.reset();
	});

	afterEach(() => {
		cleanup();
		vi.useRealTimers();
		chunkGate.pending = null;
		chunkGate.controllerError = false;
		vi.restoreAllMocks();
		testContext.current = null;
	});

	const descriptor = {
		id: 'terminal:terminal-a',
		type: 'terminal',
		terminalId: 'terminal-a',
	} satisfies SurfaceDescriptor;
	const sessions = { 'terminal-a': { runtimeState: 'ready' } } as const;

	async function failedTerminal() {
		const mounted = renderSurface(descriptor, 'window-main', sessions);
		await mounted.settle();
		expect(screen.getByText(m.lazy_content_load_failed())).toBeTruthy();
		return mounted;
	}

	it('recovers from controller lookup failure outside the lazy renderer', async () => {
		chunkGate.failures = 0;
		chunkGate.controllerError = true;
		renderSurface(portableSingletonDescriptor('usage'), 'window-main');
		expect(await screen.findByText('Controller unavailable')).toBeTruthy();
		expect(screen.getByRole('button', { name: m.common_reload_application() })).toBeTruthy();
		expect(screen.getByRole('button', { name: m.workspace_close_view() })).toBeTruthy();
		chunkGate.controllerError = false;
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByTestId('lazy-panel-stub')).toBeTruthy();
	});

	it('keeps recovery and focuses Retry when shown again', async () => {
		const mounted = await failedTerminal();
		await mounted.view.rerender({ visible: false });
		mounted.frameBridge.deactivate();
		await mounted.view.rerender({ visible: true });
		await mounted.context.workspace.retryPresentation(descriptor.id, 'window-main');
		mounted.context.frames.focus(descriptor.id, 'window-main');
		expect(document.activeElement).toBe(screen.getByRole('button', { name: m.common_retry() }));
		expect(screen.getByText(m.lazy_content_load_failed())).toBeTruthy();
	});

	it('times out a hung retry and preserves all recovery actions', async () => {
		await failedTerminal();
		chunkGate.pending = new Promise<never>(() => {});
		vi.useFakeTimers();
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		await vi.advanceTimersByTimeAsync(FRAME_REGISTRATION_TIMEOUT_MS + 1);
		expect(screen.getByText('Timed out while activating the surface renderer')).toBeTruthy();
		for (const name of [m.common_retry(), m.common_reload_application(), m.workspace_close_view()]) {
			expect(screen.getByRole('button', { name })).toBeTruthy();
		}
	});

	it('reports attachment errors after retry', async () => {
		await failedTerminal();
		vi.spyOn(surfaceRendererTestProbe, 'attach').mockImplementationOnce(() => {
			throw new Error('Attachment failed');
		});
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByText('Attachment failed')).toBeTruthy();
	});

	it('ignores late rejections after moving to another window', async () => {
		vi.useFakeTimers();
		const old = Promise.withResolvers<never>();
		chunkGate.pending = old.promise;
		const first = renderSurface(descriptor, 'window-main', sessions);
		first.view.unmount();
		chunkGate.pending = new Promise<never>(() => {});
		const next = renderSurface(descriptor, 'mobile', sessions, first.frameBridge);
		const settling = next.settle();
		await vi.advanceTimersByTimeAsync(0);
		old.reject(new Error('Stale import'));
		await vi.advanceTimersByTimeAsync(FRAME_REGISTRATION_TIMEOUT_MS + 1);
		await settling;
		expect(screen.getByText('Timed out while activating the surface renderer')).toBeTruthy();
	});

	it('keeps chunk recovery past the timeout and attaches the retried renderer', async () => {
		const mounted = renderSurface(descriptor, 'window-main', sessions);
		expect(await screen.findByText(m.lazy_content_load_failed())).toBeTruthy();
		expect(screen.getByRole('button', { name: m.common_reload_application() })).toBeTruthy();
		expect(screen.getByRole('button', { name: m.workspace_close_view() })).toBeTruthy();

		vi.useFakeTimers();
		const settling = mounted.settle();
		await vi.advanceTimersByTimeAsync(FRAME_REGISTRATION_TIMEOUT_MS + 1);
		await settling;

		expect(screen.getByText(m.lazy_content_load_failed())).toBeTruthy();
		expect(screen.queryByText('Timed out while activating the surface renderer')).toBeNull();
		expect(mounted.context.workspace.attachmentErrors[descriptor.id]).toBeUndefined();
		vi.useRealTimers();

		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(await screen.findByTestId('lazy-panel-stub')).toBeTruthy();
		await waitFor(() => expect(surfaceRendererTestProbe.attached).toBe(1));
	});
});
