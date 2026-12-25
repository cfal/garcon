import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import { SurfaceFrameRegistry } from '$lib/workspace/surface-frame-registry.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import * as m from '$lib/paraglide/messages.js';
import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';
import {
	SURFACE_KIND_BEHAVIOUR,
	SURFACE_KINDS_UNDER_TEST,
	surfaceOfKind,
} from '$lib/workspace/__tests__/surface-kind-behaviour-fixtures.js';

interface FrameContext {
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
	files: Pick<FileSessionRegistry, 'get'>;
	terminals: Pick<TerminalRegistry, 'sessions'>;
	frames: SurfaceFrameRegistry;
}

const testContext = vi.hoisted(() => ({ current: null as FrameContext | null }));

vi.mock('$lib/context', () => ({
	getFileSessions: () => testContext.current?.files,
	getSurfaceFrames: () => testContext.current?.frames,
	getTerminalRegistry: () => testContext.current?.terminals,
	getWorkspaceCoordinator: () => testContext.current?.workspace,
}));

vi.mock('$lib/components/workspace/PortableSurfaceContent.svelte', async () => ({
	default: (await import('./PortableSurfaceContentStub.svelte')).default,
}));

const PortableSurfaceFrame = (await import('../PortableSurfaceFrame.svelte')).default;

const appendToChatDraft: ChatDraftAppend = () => 'unavailable';
const kindCases = SURFACE_KINDS_UNDER_TEST.map((kind) => ({
	kind,
	...SURFACE_KIND_BEHAVIOUR[kind],
}));

afterEach(() => {
	cleanup();
	testContext.current = null;
});

function renderFrame(
	surface: ReturnType<typeof surfaceOfKind>,
	presentation: 'mobile' | 'window-main',
) {
	testContext.current = {
		workspace: {
			get attachmentErrors() {
				return {};
			},
			frameVersion: () => 0,
			noteSurfaceFocus: vi.fn(),
			closeSurface: vi.fn(async () => true),
			isSurfaceCloseBlocked: () => false,
			mobileBack: vi.fn(async () => {}),
			retryPresentation: vi.fn(async () => {}),
		},
		files: { get: () => null },
		terminals: { sessions: {} },
		frames: new SurfaceFrameRegistry(),
	} satisfies FrameContext;
	return render(PortableSurfaceFrame, {
		surface,
		presentation,
		visible: true,
		style: '',
		onAppendToChatDraft: appendToChatDraft,
		frameBridge: new SurfaceFrameBridge(),
	});
}

describe.each(kindCases)(
	'PortableSurfaceFrame with a $kind surface',
	({ kind, phoneNavigation }) => {
		it('draws Back and Close on the phone only when the kind navigates by the frame header', async () => {
			const view = renderFrame(surfaceOfKind(kind), 'mobile');

			expect(screen.getByTestId('portable-surface-content')).toBeTruthy();
			expect(Boolean(screen.queryByRole('button', { name: m.workspace_back() }))).toBe(
				phoneNavigation === 'frame-header',
			);
			expect(Boolean(screen.queryByRole('button', { name: m.workspace_close_view() }))).toBe(
				phoneNavigation === 'frame-header',
			);

			await view.unmount();
		});

		it('draws neither Back nor Close in a window', async () => {
			const view = renderFrame(surfaceOfKind(kind), 'window-main');

			expect(screen.getByTestId('portable-surface-content')).toBeTruthy();
			expect(screen.queryByRole('button', { name: m.workspace_back() })).toBeNull();
			expect(screen.queryByRole('button', { name: m.workspace_close_view() })).toBeNull();

			await view.unmount();
		});
	},
);
