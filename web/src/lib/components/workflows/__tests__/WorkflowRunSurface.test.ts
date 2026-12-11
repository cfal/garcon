import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowRunDetail } from '$shared/workflow-types';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { WorkflowRunSession, type WorkflowRunApi } from '$lib/workflows/runs/workflow-run-session.svelte.js';
import { reviewLoopTrace } from '$lib/workflows/__tests__/workflow-fixtures.js';
import WorkflowRunSurfaceTestHost from './WorkflowRunSurfaceTestHost.svelte';

afterEach(cleanup);

function detail(overrides: Partial<WorkflowRunDetail> = {}): WorkflowRunDetail {
	return {
		run: {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'needs-attention',
			archived: false,
			bundleDigest: 'sha256:synthetic-review',
			journalVersion: 2,
			isDraftTest: false,
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		},
		inputs: {},
		budget: { launchesUsed: 0, maxLaunches: 3 },
		trace: [],
		pending: [],
		...overrides,
	};
}

function mount(response: WorkflowRunDetail) {
	const never = () => new Promise<never>(() => undefined);
	const api: WorkflowRunApi = {
		getRun: vi.fn(async () => response),
		getBundle: never,
		decide: never,
		stop: never,
		retry: never,
		abandon: never,
		archive: never,
		previewBudget: never,
		extendBudget: never,
	};
	const session = new WorkflowRunSession(
		'run-synthetic',
		api,
		{ read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
		{
			loadEditorRuntime: never,
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 12,
			}),
		},
	);
	render(WorkflowRunSurfaceTestHost, {
		workflows: { ownerReady: true, run: () => session },
		workspace: {
			closeSurface: vi.fn(),
			showChatInWindow: vi.fn(),
			showChatInCurrentWindow: vi.fn(),
		},
		settings: createLocalSettingsStore(),
		runId: 'run-synthetic',
	});
	return session;
}

describe('WorkflowRunSurface', () => {
	it('explains a terminal needs-attention run that has no operations', async () => {
		const session = mount(
			detail({
				diagnostic: {
					severity: 'error',
					code: 'WORKFLOW_BUNDLE_UNSUPPORTED',
					message: 'The pinned workflow uses an unsupported runtime version.',
				},
			}),
		);
		await waitFor(() =>
			expect(screen.getByRole('alert').textContent).toContain('unsupported runtime version'),
		);
		expect(screen.getByText('No operations yet.')).toBeTruthy();
		expect(screen.getByText('0 of 3 launches used')).toBeTruthy();
		session.dispose();
	});

	it('falls back to a generic explanation when needs-attention has no diagnostic', async () => {
		const session = mount(detail());
		await waitFor(() => expect(screen.getByText(/This run needs attention/)).toBeTruthy());
		session.dispose();
	});

	it('shows attempt reasons for the selected operation in the live inspector', async () => {
		const trace = reviewLoopTrace().slice(0, 1);
		trace[0] = {
			...trace[0],
			status: 'unknown',
			attempts: [{ number: 1, status: 'unknown', reason: 'The executor disconnected after dispatch.' }],
		};
		const session = mount(detail({ run: { ...detail().run, status: 'running' }, trace }));
		session.traceView.select('op-write');
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-attempt-reason]')?.textContent).toBe(
				'The executor disconnected after dispatch.',
			),
		);
		expect(screen.getByRole('button', { name: 'Abandon run' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
		session.dispose();
	});
});

describe('WorkflowRunSurface pinned source', () => {
	it('attaches the read-only pinned source on first open after the frame is already active', async () => {
		const never = () => new Promise<never>(() => undefined);
		const runtimeModule = await import('$lib/workflows/source/workflow-editor-runtime.js');
		const session = new WorkflowRunSession(
			'run-synthetic',
			{
				getRun: async () => detail({ run: { ...detail().run, status: 'running' } }),
				getBundle: async () => ({
					bundleDigest: 'sha256:synthetic-review',
					bundle: { entry: 'workflow.lua', files: { 'workflow.lua': 'return workflow { name = "Pinned" }' } },
				}),
				decide: never,
				stop: never,
				retry: never,
				abandon: never,
				archive: never,
				previewBudget: never,
				extendBudget: never,
			},
			{
				read: () => ({ trace: { view: 'list', selectedId: null, camera: null }, pane: 'source', selectedFile: null }),
				write: () => undefined,
				remove: () => undefined,
				removeAll: () => undefined,
			},
			{
				loadEditorRuntime: async () => runtimeModule,
				editorSettings: () => ({
					editorThemeId: 'standard-light',
					wordWrap: false,
					showLineNumbers: true,
					fontSize: 12,
				}),
			},
		);
		const rendered = render(WorkflowRunSurfaceTestHost, {
			workflows: { ownerReady: true, run: () => session },
			workspace: { closeSurface: vi.fn(), showChatInWindow: vi.fn(), showChatInCurrentWindow: vi.fn() },
			settings: createLocalSettingsStore(),
			runId: 'run-synthetic',
		});
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')?.textContent).toContain('Pinned'));
		expect(session.sourceView?.editor?.canRun('indent')).toBe(false);
		session.dispose();
	});
});

describe('WorkflowRunSurface occlusion', () => {
	it('keeps a pinned source that resolves while occluded detached until the surface is shown', async () => {
		const never = () => new Promise<never>(() => undefined);
		const runtimeModule = await import('$lib/workflows/source/workflow-editor-runtime.js');
		const bundle = Promise.withResolvers<{ bundleDigest: string; bundle: { entry: string; files: Record<string, string> } }>();
		const session = new WorkflowRunSession(
			'run-synthetic',
			{
				getRun: async () => detail({ run: { ...detail().run, status: 'running' } }),
				getBundle: () => bundle.promise,
				decide: never,
				stop: never,
				retry: never,
				abandon: never,
				archive: never,
				previewBudget: never,
				extendBudget: never,
			},
			{
				read: () => ({ trace: { view: 'list', selectedId: null, camera: null }, pane: 'source', selectedFile: null }),
				write: () => undefined,
				remove: () => undefined,
				removeAll: () => undefined,
			},
			{
				loadEditorRuntime: async () => runtimeModule,
				editorSettings: () => ({
					editorThemeId: 'standard-light',
					wordWrap: false,
					showLineNumbers: true,
					fontSize: 12,
				}),
			},
		);
		await session.refresh();
		const props = {
			workflows: { ownerReady: true, run: () => session },
			workspace: { closeSurface: vi.fn(), showChatInWindow: vi.fn(), showChatInCurrentWindow: vi.fn() },
			settings: createLocalSettingsStore(),
			runId: 'run-synthetic',
		};
		const rendered = render(WorkflowRunSurfaceTestHost, { ...props, visible: false });
		bundle.resolve({
			bundleDigest: 'sha256:synthetic-review',
			bundle: { entry: 'workflow.lua', files: { 'workflow.lua': 'return workflow { name = "Pinned" }' } },
		});
		await waitFor(() => expect(session.sourceView).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(session.sourceView?.editor?.isAttached ?? false).toBe(false);
		await rendered.rerender({ ...props, visible: true });
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')?.textContent).toContain('Pinned'));
		session.dispose();
	});
});
