import {
	WORKFLOW_SEMANTICS,
	type WorkflowBundle,
	type WorkflowDefinition,
	type WorkflowDefinitionResponse,
	type WorkflowValidateResponse,
} from '$shared/workflow-types';
import type {
	PublishedWorkflowScheduledPromptTarget,
	ScheduledPrompt,
} from '$shared/scheduled-prompts';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import type { WorkflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import WorkflowScheduleReview from '../WorkflowScheduleReview.svelte';
import { ScheduleReviewWorkspace } from './workflow-schedule-review-harness.svelte.js';

vi.mock('../WorkflowScheduleUpdateDialog.svelte', async () => import('./WorkflowScheduleReviewDialogStub.svelte'));

let prompts: ScheduledPromptsStore;
let workspace: ScheduleReviewWorkspace;
vi.mock('$lib/context', async (original) => ({
	...await original<typeof import('$lib/context')>(),
	getScheduledPrompts: () => prompts,
	getWorkflowWorkspace: () => workspace,
}));

const fetcher = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();

function revision(number: number, definitionId = 'definition-test'): WorkflowDefinition {
	return {
		definitionId,
		name: 'Nightly review',
		revision: number,
		bundleDigest: `sha256:save-${number}`,
	};
}

function workflowSchedule(
	overrides: Partial<PublishedWorkflowScheduledPromptTarget> = {},
): ScheduledPrompt {
	return {
		id: 'schedule-test',
		enabled: true,
		name: 'Nightly review',
		prompt: 'Published workflow',
		createdAt: '2030-01-01T00:00:00.000Z',
		updatedAt: '2030-01-01T00:00:00.000Z',
		schedule: { type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' },
		target: {
			type: 'published-workflow',
			definitionId: 'definition-test',
			revision: 1,
			target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
			inputs: {},
			budget: { maxLaunches: 1 },
			remainingFirings: 2,
			...overrides,
		},
	};
}

function storeWith(...items: ScheduledPrompt[]): ScheduledPromptsStore {
	const store = new ScheduledPromptsStore();
	store.applySnapshot({ revision: 1, prompts: items, runLog: [] });
	return store;
}

function bundleFor(digest: string): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': `# ${digest}` },
	};
}

function validationFor(draftRevision: number, bundleDigest: string): WorkflowValidateResponse {
	return {
		draftRevision,
		bundleDigest,
		program: { name: 'Nightly review', inputs: { count: 'number' }, actions: [] },
		diagnostics: [],
	};
}

function reviewFetch(url: string, init: RequestInit): Promise<Response> {
	const parsed = new URL(url, 'http://localhost');
	if (parsed.pathname === '/api/v1/workflows/bundles') {
		const digest = parsed.searchParams.get('digest') ?? '';
		return Promise.resolve(Response.json({ bundleDigest: digest, bundle: bundleFor(digest) }));
	}
	if (parsed.pathname === '/api/v1/workflows/validate') {
		const body = JSON.parse(String(init.body)) as { draftRevision: number; bundle: WorkflowBundle };
		return Promise.resolve(Response.json(validationFor(body.draftRevision, 'sha256:save-2')));
	}
	return Promise.resolve(new Response(null, { status: 404 }));
}

let head: WorkflowDefinition;
let detailCalls: { id: string; cursor: string | undefined }[];
let detailImpl: WorkflowDefinitionApi['detail'];

beforeEach(() => {
	head = revision(2);
	detailCalls = [];
	detailImpl = async () => ({ definition: head, revisions: [head] });
	prompts = storeWith(workflowSchedule());
	workspace = new ScheduleReviewWorkspace({
		list: async () => ({ definitions: [] }),
		detail: (id, cursor, signal) => {
			detailCalls.push({ id, cursor });
			return detailImpl(id, cursor, signal);
		},
		bundle: async () => {
			throw new Error('unused');
		},
		validate: async () => {
			throw new Error('unused');
		},
	});
	fetcher.mockReset();
	fetcher.mockImplementation(reviewFetch);
	vi.stubGlobal('fetch', fetcher);
});

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

describe('WorkflowScheduleReview', () => {
	it('renders nothing for a schedule that is no longer listed', () => {
		prompts = storeWith();
		const { container } = render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		expect(container.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull();
		expect(detailCalls).toHaveLength(0);
	});

	it('shows checking before reporting an earlier save and offers review', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		detailImpl = () => pending.promise;
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		expect(screen.getByText('Checking save…')).toBeTruthy();
		pending.resolve({ definition: revision(2), revisions: [revision(2)] });
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toBeTruthy();
		expect(detailCalls).toEqual([{ id: 'definition-test', cursor: undefined }]);
	});

	it('reports the latest save without offering an update', () => {
		prompts = storeWith(workflowSchedule({ revision: 1 }));
		workspace.saveHeads?.prime([revision(1)]);
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		expect(screen.getByText('Uses latest save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		expect(detailCalls).toHaveLength(0);
	});

	it('keeps an exhausted schedule visible without an update action', async () => {
		prompts = storeWith(workflowSchedule({ remainingFirings: 0 }));
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
	});

	it('reports a failed lookup as unavailable and recovers on retry', async () => {
		detailImpl = async () => {
			throw new Error('Offline');
		};
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		expect(await screen.findByText("Couldn't check the latest save")).toBeTruthy();
		expect(screen.queryByText('Uses latest save')).toBeNull();
		detailImpl = async () => ({ definition: revision(2), revisions: [revision(2)] });
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(await screen.findByRole('button', { name: 'Review & update' })).toBeTruthy();
		expect(detailCalls).toHaveLength(2);
	});

	it('does not open a review from repeatedly invalidated reads', async () => {
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		const open = await screen.findByRole('button', { name: 'Review & update' });
		detailImpl = async () => {
			workspace.saveHeads?.markStale();
			return { definition: head, revisions: [head] };
		};
		await fireEvent.click(open);
		await screen.findByRole('alert');
		expect(detailCalls).toHaveLength(3);
		expect(fetcher).not.toHaveBeenCalled();
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
	});

	it('opens the schedule dialog with the exact refreshed latest save and validation', async () => {
		const onviewschedules = vi.fn();
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test', onviewschedules });
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		const dialog = await screen.findByRole('button', { name: 'Close review stub' });
		const stub = dialog.closest('[data-slot="schedule-dialog-stub"]');
		expect(stub?.getAttribute('data-definition-id')).toBe('definition-test');
		expect(stub?.getAttribute('data-revision')).toBe('2');
		expect(stub?.getAttribute('data-bundle-digest')).toBe('sha256:save-2');
		expect(stub?.getAttribute('data-program-name')).toBe('Nightly review');
		expect(stub?.getAttribute('data-schedule-id')).toBe('schedule-test');
		expect(detailCalls).toHaveLength(2);
		expect(fetcher.mock.calls.map(([url]) => new URL(url, 'http://localhost').pathname)).toEqual([
			'/api/v1/workflows/bundles',
			'/api/v1/workflows/validate',
		]);
		const bundleUrl = new URL(fetcher.mock.calls[0][0], 'http://localhost');
		expect(bundleUrl.searchParams.get('digest')).toBe('sha256:save-2');
		const validateBody = JSON.parse(String(fetcher.mock.calls[1][1].body));
		expect(validateBody).toEqual({ draftRevision: 2, bundle: bundleFor('sha256:save-2') });
		await fireEvent.click(screen.getByRole('button', { name: 'View schedules stub' }));
		expect(onviewschedules).toHaveBeenCalledWith('schedule-test');
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
	});

	it('closes the review without navigation when schedules are viewed without a callback', async () => {
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'View schedules stub' }));
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
	});

	it('closes the review on cancel and recovers from a failed latest save load', async () => {
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Close review stub' }));
		expect(screen.getByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toHaveProperty('disabled', false);
		fetcher.mockImplementation(async (url, init) => {
			const parsed = new URL(url, 'http://localhost');
			if (parsed.pathname === '/api/v1/workflows/bundles') return reviewFetch(url, init);
			throw new TypeError('Offline');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		expect((await screen.findByRole('alert')).textContent).toContain('Offline');
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
		fetcher.mockImplementation(reviewFetch);
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		expect(await screen.findByRole('button', { name: 'Close review stub' })).toBeTruthy();
	});

	it('keeps the open review when the head changes and reopens the newer save only after an explicit retry', async () => {
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await screen.findByRole('button', { name: 'Close review stub' });
		head = revision(3);
		workspace.saveHeads?.prime([revision(3)]);
		await tick();
		expect(screen.getByRole('button', { name: 'Close review stub' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toHaveProperty('disabled', true);
		expect(detailCalls).toHaveLength(2);
		await fireEvent.click(screen.getByRole('button', { name: 'Close review stub' }));
		expect(screen.getByRole('button', { name: 'Review & update' })).toHaveProperty('disabled', false);
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		const dialog = await screen.findByRole('button', { name: 'Close review stub' });
		const stub = dialog.closest('[data-slot="schedule-dialog-stub"]');
		expect(stub?.getAttribute('data-revision')).toBe('3');
		expect(stub?.getAttribute('data-bundle-digest')).toBe('sha256:save-3');
		expect(detailCalls).toHaveLength(3);
	});

	it('aborts and clears when the schedule selection becomes stale', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		detailImpl = async () => ({ definition: revision(2), revisions: [revision(2)] });
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await screen.findByRole('button', { name: 'Review & update' });
		detailImpl = () => pending.promise;
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() => expect(detailCalls).toHaveLength(2));
		prompts.applySnapshot({ revision: 2, prompts: [], runLog: [] });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull(),
		);
		pending.resolve({ definition: revision(2), revisions: [revision(2)] });
		await Promise.resolve();
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
		expect(fetcher).not.toHaveBeenCalled();
	});

	it('aborts and clears on authority loss', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		detailImpl = async () => ({ definition: revision(2), revisions: [revision(2)] });
		render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await screen.findByRole('button', { name: 'Review & update' });
		detailImpl = () => pending.promise;
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() => expect(detailCalls).toHaveLength(2));
		workspace.loseAuthority();
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull(),
		);
		pending.resolve({ definition: revision(2), revisions: [revision(2)] });
		await Promise.resolve();
		expect(screen.queryByRole('button', { name: 'Close review stub' })).toBeNull();
		expect(fetcher).not.toHaveBeenCalled();
	});

	it('aborts and clears when the context closes during review loading', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		detailImpl = async () => ({ definition: revision(2), revisions: [revision(2)] });
		const rendered = render(WorkflowScheduleReview, { scheduleId: 'schedule-test' });
		await screen.findByRole('button', { name: 'Review & update' });
		detailImpl = () => pending.promise;
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() => expect(detailCalls).toHaveLength(2));
		rendered.unmount();
		pending.resolve({ definition: revision(2), revisions: [revision(2)] });
		await Promise.resolve();
		expect(fetcher).not.toHaveBeenCalled();
	});
});
