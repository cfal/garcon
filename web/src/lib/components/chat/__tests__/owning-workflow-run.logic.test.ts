import { describe, expect, it } from 'vitest';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { owningWorkflowRun } from '../owning-workflow-run.js';

function run(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Run A',
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

describe('owningWorkflowRun', () => {
	it('returns the run whose owned branch contains the chat', () => {
		const owner = run({ runId: 'run-a', ownedChatIds: ['direct', 'nested'] });
		expect(owningWorkflowRun([owner], 'direct')?.runId).toBe('run-a');
		expect(owningWorkflowRun([owner], 'nested')?.runId).toBe('run-a');
	});

	it('finds delegated descendants omitted from childChatIds', () => {
		const owner = run({
			childChatIds: ['direct'],
			ownedChatIds: ['direct', 'delegated-grandchild'],
		});
		expect(owningWorkflowRun([owner], 'delegated-grandchild')?.runId).toBe('run-a');
	});

	it('ignores chats only present in contacted links or missing from ownedChatIds', () => {
		const contactor = run({
			runId: 'contactor',
			ownedChatIds: [],
			links: [
				{ operationId: 'resume', attempt: 1, chatId: 'external', attemptCount: 1, active: true },
			],
		});
		const otherOwner = run({ runId: 'owner', ownedChatIds: ['external'] });
		expect(owningWorkflowRun([contactor], 'external')).toBeUndefined();
		expect(owningWorkflowRun([contactor, otherOwner], 'external')?.runId).toBe('owner');
	});

	it('finds owners of archived runs and chats moved away from their run branch', () => {
		const archived = run({ runId: 'archived', isArchived: true, ownedChatIds: ['moved-child'] });
		expect(owningWorkflowRun([archived], 'moved-child')?.runId).toBe('archived');
	});

	it('returns undefined for empty chatId, missing runs, or deleted chatIds', () => {
		const owner = run({ ownedChatIds: ['present'] });
		expect(owningWorkflowRun([owner], '')).toBeUndefined();
		expect(owningWorkflowRun(undefined, 'present')).toBeUndefined();
		expect(owningWorkflowRun([], 'present')).toBeUndefined();
		expect(owningWorkflowRun([run({ ownedChatIds: [] })], 'deleted')).toBeUndefined();
	});
});
