import { beforeEach, expect, it, vi } from 'vitest';
import {
	normalizeCreateScheduledPromptResponse,
	type CreateScheduledPromptResponse,
	type CreateWorkflowScheduleRequest,
	type PublishedWorkflowScheduledPromptTarget,
} from '$shared/scheduled-prompts';
import { apiPost } from '../client.js';
import { createWorkflowSchedule } from '../workflow-schedules.js';

vi.mock('../client.js', () => ({ apiPost: vi.fn() }));

const request = {
	expectedRevision: 5,
	configDigest: 'sha256:synthetic-config',
	config: {
		definitionId: 'synthetic-definition',
		revision: 3,
		target: { executorId: 'local', projectPath: '/synthetic', agentId: 'agent-a' },
		inputs: { topic: 'Synthetic input' },
		budget: { maxLaunches: 1 },
		schedule: { type: 'once', runAtUtc: '2029-01-01T09:00:00.000Z' },
		maxFirings: 1,
	},
} satisfies CreateWorkflowScheduleRequest;

function receipt(identity: Pick<PublishedWorkflowScheduledPromptTarget, 'definitionId' | 'revision'>): CreateScheduledPromptResponse {
	const { target, inputs, budget, schedule, maxFirings } = request.config;
	const scheduledPrompt = {
		id: 'synthetic-schedule',
		enabled: true,
		schedule: { type: 'once' as const, nextRunAt: schedule.runAtUtc },
		target: { type: 'published-workflow' as const, ...identity, target, inputs, budget, remainingFirings: maxFirings },
		prompt: 'Synthetic scheduled workflow',
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
	return { success: true, scheduledPrompt, snapshot: { revision: 6, prompts: [scheduledPrompt], runLog: [] } };
}

beforeEach(() => vi.resetAllMocks());

it('accepts a schedule receipt bound to the submitted published revision', async () => {
	const { definitionId, revision } = request.config;
	const response = receipt({ definitionId, revision });
	vi.mocked(apiPost).mockResolvedValueOnce(response);
	await expect(createWorkflowSchedule(request)).resolves.toEqual(response);
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/scheduled-prompts/workflows', request);
});

it.each([
	{ definitionId: 'other-definition', revision: request.config.revision },
	{ definitionId: request.config.definitionId, revision: request.config.revision + 1 },
])('rejects a well-formed receipt for $definitionId revision $revision', async (identity) => {
	const response = receipt(identity);
	expect(normalizeCreateScheduledPromptResponse(response)).toEqual(response);
	vi.mocked(apiPost).mockResolvedValueOnce(response);
	await expect(createWorkflowSchedule(request)).rejects.toThrow('Invalid workflow response at workflowSchedule');
});
