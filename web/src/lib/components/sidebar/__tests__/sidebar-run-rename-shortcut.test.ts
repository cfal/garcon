import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { renameWorkflowRun } from '$lib/api/workflows';
import type { WorkflowRunResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import SidebarChatListHost from './SidebarChatListHost.svelte';

vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	renameWorkflowRun: vi.fn(),
}));

const runId = '1700000000000001';
const otherRunId = '1700000000000002';

function makeRun(id: string, name: string): WorkflowSidebarRun {
	return {
		runId: id,
		name,
		status: 'completed',
		origin: { kind: 'manual' },
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 3,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace/release',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
	};
}

function makeControls(runs: WorkflowSidebarRun[]): SidebarWorkflowControls {
	return {
		runs,
		runsAvailable: true,
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		chatTitle: () => '',
		refresh: vi.fn(),
	};
}

async function mount(runs: WorkflowSidebarRun[]) {
	let emit: (id: string) => void = () => {};
	const controls = makeControls(runs);
	const view = render(SidebarChatListHost, {
		chats: [],
		workflowControls: controls,
		onRenameRunSubscriber: (subscriber) => {
			emit = subscriber;
		},
	});
	await tick();
	return { view, controls, emit: (id: string) => emit(id) };
}

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('workflow run rename shortcut in the sidebar chat list', () => {
	const renamed: WorkflowRunResponse = {
		run: {
			runId,
			name: 'Release v2',
			status: 'completed',
			origin: { kind: 'manual' },
			archived: false,
			bundleDigest: 'digest',
			journalVersion: 3,
			isDraftTest: false,
			createdAt: '2025-01-01T00:00:00.000Z',
			updatedAt: '2025-01-01T00:00:00.000Z',
		},
	};

	it('opens the rename dialog for the requested run and saves under a fresh request id', async () => {
		vi.mocked(renameWorkflowRun).mockResolvedValueOnce(renamed);
		const { controls, emit } = await mount([makeRun(runId, 'Release check')]);

		emit(runId);
		const dialog = await screen.findByRole('dialog', { name: 'Rename run' });
		const input = dialog.querySelector('input') as HTMLInputElement;
		expect(input.value).toBe('Release check');
		expect(renameWorkflowRun).not.toHaveBeenCalled();

		await fireEvent.input(input, { target: { value: '  Release v2  ' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(renameWorkflowRun).toHaveBeenCalledTimes(1);
		expect(vi.mocked(renameWorkflowRun).mock.calls[0]?.[0]).toEqual({
			runId,
			requestId: expect.any(String),
			name: 'Release v2',
		});
		expect(controls.refresh).toHaveBeenCalledTimes(1);
	});

	it('ignores a run that is no longer listed', async () => {
		const { emit } = await mount([]);
		emit(runId);
		await tick();
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('keeps the open dialog and its typed name when another rename is requested', async () => {
		const { emit } = await mount([makeRun(runId, 'Release check'), makeRun(otherRunId, 'Other')]);

		emit(runId);
		const dialog = await screen.findByRole('dialog', { name: 'Rename run' });
		const input = dialog.querySelector('input') as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'Draft' } });

		emit(otherRunId);
		await tick();
		expect(screen.getAllByRole('dialog')).toEqual([dialog]);
		expect(input.value).toBe('Draft');
	});
});
