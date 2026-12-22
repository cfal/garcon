import type {
	WorkflowCause,
	WorkflowPendingFixture,
	WorkflowRunDetail,
	WorkflowSidebarRun,
	WorkflowSimulateResponse,
	WorkflowTraceOperation,
	WorkflowValidateResponse,
} from '$shared/workflow-types';

export const SYNTHETIC_DIGEST = 'sha256:synthetic-review';

export function workflowSidebarRun(
	runId: string,
	overrides: Partial<WorkflowSidebarRun> = {},
): WorkflowSidebarRun {
	return {
		runId,
		name: `Synthetic run ${runId}`,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-12-11T00:00:00Z',
		journalVersion: 1,
		attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/synthetic',
		executorId: 'local',
		isArchived: false,
		isPinned: false,
		childChatIds: [],
		ownedChatIds: [],
		...overrides,
	};
}

function operation(
	id: string,
	kind: WorkflowTraceOperation['kind'],
	actionId: string,
	occurrence: number,
	causes: WorkflowCause[],
	extra: Partial<WorkflowTraceOperation> = {},
): WorkflowTraceOperation {
	return {
		id,
		kind,
		branchPath: [],
		actionId,
		occurrence,
		status: 'completed',
		data: {},
		attempts: [],
		causes,
		source: { bundleDigest: SYNTHETIC_DIGEST, relativeFile: 'workflow.py', line: 1 },
		...extra,
	};
}

export function outstanding(
	overrides: Partial<WorkflowRunDetail['outstanding']> = {},
): WorkflowRunDetail['outstanding'] {
	return { claimedAttempts: 0, unknownAttempts: 0, canArchive: false, canAbandon: false, ...overrides };
}

export function reviewLoopTrace(): WorkflowTraceOperation[] {
	return [
		operation('op-write', 'agent', 'write', 1, [{ kind: 'entry' }], {
			data: { topic: 'Synthetic topic' },
			result: { text: 'Synthetic draft A' },
			source: { bundleDigest: SYNTHETIC_DIGEST, relativeFile: 'workflow.py', line: 23 },
		}),
		operation('op-review-1', 'user_decision', 'review', 1, [
			{ kind: 'completion', operationId: 'op-write' },
		]),
		operation(
			'op-fix-1',
			'fork',
			'fix',
			1,
			[{ kind: 'choice', operationId: 'op-review-1', choiceId: 'changes_requested' }],
			{ forkFrom: 'op-write', result: { text: 'Synthetic draft B' } },
		),
		operation('op-review-2', 'user_decision', 'review', 2, [
			{ kind: 'completion', operationId: 'op-fix-1' },
		]),
		operation(
			'op-fix-2',
			'fork',
			'fix',
			2,
			[{ kind: 'choice', operationId: 'op-review-2', choiceId: 'changes_requested' }],
			{ forkFrom: 'op-fix-1', result: { text: 'Synthetic draft C' } },
		),
		operation('op-review-3', 'user_decision', 'review', 3, [
			{ kind: 'completion', operationId: 'op-fix-2' },
		]),
	];
}

export function simulateResponse(
	overrides: Partial<WorkflowSimulateResponse> = {},
): WorkflowSimulateResponse {
	return {
		kind: 'simulation',
		draftRevision: 0,
		bundleDigest: SYNTHETIC_DIGEST,
		scenarioDigest: 'sha256:synthetic-scenario',
		status: 'completed',
		pending: [],
		trace: reviewLoopTrace(),
		diagnostics: [],
		unusedFixtures: [],
		truncated: false,
		result: { text: 'Synthetic draft C' },
		...overrides,
	};
}

export function pendingDecision(operationId: string, occurrence: number): WorkflowPendingFixture {
	return {
		operationId,
		branchPath: [],
		actionId: 'review',
		occurrence,
		kind: 'user_decision',
		choices: [
			{ id: 'approved', fields: {} },
			{ id: 'changes_requested', fields: { feedback: 'text' } },
		],
		accepts: ['decision'],
	};
}

export function validateResponse(
	overrides: Partial<WorkflowValidateResponse> = {},
): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: SYNTHETIC_DIGEST,
		program: {
			name: 'Synthetic review',
			inputs: { topic: 'text' },
			actions: [
				{ id: 'write', kind: 'agent', settings: {}, choices: [], signals: {} },
				{ id: 'fix', kind: 'agent', settings: {}, choices: [], signals: {} },
				{
					id: 'review',
					kind: 'user_decision',
					settings: {},
					choices: [
						{ id: 'approved', fields: {} },
						{ id: 'changes_requested', fields: { feedback: 'text' } },
					],
					signals: {},
				},
			],
		},
		diagnostics: [],
		...overrides,
	};
}
