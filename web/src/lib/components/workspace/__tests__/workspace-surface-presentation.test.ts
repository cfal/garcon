import { describe, expect, it, vi } from 'vitest';
import { PORTABLE_SINGLETON_KINDS, type ActiveSurfaceKind } from '$lib/workspace/surface-types.js';
import { SURFACE_KINDS_UNDER_TEST } from '$lib/workspace/__tests__/surface-kind-behaviour-fixtures.js';

const surfaceModules = vi.hoisted(() => {
	const loaded: string[] = [];
	const rendererModule = (kind: string) => () => {
		loaded.push(kind);
		return { default: { kind } };
	};
	return { loaded, rendererModule };
});

vi.mock(
	'$lib/components/terminal/TerminalSurface.svelte',
	surfaceModules.rendererModule('terminal'),
);
vi.mock(
	'$lib/components/terminal/TerminalLauncherSurface.svelte',
	surfaceModules.rendererModule('terminal-launcher'),
);
vi.mock('$lib/components/files/FileSurface.svelte', surfaceModules.rendererModule('file'));
vi.mock('$lib/components/browser/BrowserSurface.svelte', surfaceModules.rendererModule('browser'));
vi.mock('$lib/components/git/GitWorkbenchPanel.svelte', surfaceModules.rendererModule('git'));
vi.mock('$lib/components/files/FilesPanel.svelte', surfaceModules.rendererModule('files'));
vi.mock('$lib/components/git/GitHistoryPanel.svelte', surfaceModules.rendererModule('git-history'));
vi.mock('$lib/components/git/GitComparePanel.svelte', surfaceModules.rendererModule('git-compare'));
vi.mock('$lib/components/tickets/TicketsPanel.svelte', surfaceModules.rendererModule('tickets'));
vi.mock('$lib/components/git/CommitSurface.svelte', surfaceModules.rendererModule('commit'));
vi.mock(
	'$lib/components/pr/PullRequestsPanel.svelte',
	surfaceModules.rendererModule('pull-requests'),
);
vi.mock('$lib/components/chat-map/ChatMapPanel.svelte', surfaceModules.rendererModule('chat-map'));
vi.mock(
	'$lib/components/chat-canvas/ChatCanvasSurface.svelte',
	surfaceModules.rendererModule('chat-canvas'),
);
vi.mock(
	'$lib/components/chat-board/ChatBoardPanel.svelte',
	surfaceModules.rendererModule('chat-board'),
);
vi.mock('$lib/components/usage/UsagePanel.svelte', surfaceModules.rendererModule('usage'));
vi.mock(
	'$lib/components/workflows/WorkflowEditorSurface.svelte',
	surfaceModules.rendererModule('workflow-editor'),
);
vi.mock(
	'$lib/components/workflows/WorkflowRunSurface.svelte',
	surfaceModules.rendererModule('workflow-run'),
);

const {
	WORKSPACE_SURFACE_ICONS,
	WORKSPACE_SURFACE_LABELS,
	WORKSPACE_SURFACE_RENDERERS,
	WORKSPACE_WINDOW_ADD_LABELS,
} = await import('../workspace-surface-presentation.js');

const renderedKinds = SURFACE_KINDS_UNDER_TEST.filter(
	(kind): kind is Exclude<ActiveSurfaceKind, 'chat'> => kind !== 'chat',
);
const sorted = (kinds: readonly string[]) => [...kinds].sort();

describe('workspace surface presentation tables', () => {
	it('load no surface when they are imported', () => {
		expect(surfaceModules.loaded).toEqual([]);
	});

	it('give every surface kind a default label and an icon', () => {
		expect(sorted(Object.keys(WORKSPACE_SURFACE_LABELS))).toEqual(sorted(SURFACE_KINDS_UNDER_TEST));
		expect(sorted(Object.keys(WORKSPACE_SURFACE_ICONS))).toEqual(sorted(SURFACE_KINDS_UNDER_TEST));
	});

	it('give a renderer to every kind but the chat view', () => {
		expect(sorted(Object.keys(WORKSPACE_SURFACE_RENDERERS))).toEqual(sorted(renderedKinds));
	});

	it('give every singleton an Add to window label', () => {
		expect(sorted(Object.keys(WORKSPACE_WINDOW_ADD_LABELS))).toEqual(
			sorted(PORTABLE_SINGLETON_KINDS),
		);
	});

	it.each(renderedKinds)('load the $kind renderer on demand and no other', async (kind) => {
		const before = surfaceModules.loaded.length;

		expect(await WORKSPACE_SURFACE_RENDERERS[kind]()).toEqual({ kind });

		expect(surfaceModules.loaded.slice(before)).toEqual([kind]);
	});
});
