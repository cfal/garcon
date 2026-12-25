import { beforeEach, expect, it, vi } from 'vitest';
import {
	normalizeCreateScheduledPromptResponse,
	type CreateScheduledPromptResponse,
	type PreviewWorkflowScheduleUpdateRequest,
	type PublishedWorkflowScheduledPromptTarget,
	type UpdateWorkflowScheduleRequest,
	type WorkflowScheduleConfig,
	type WorkflowSchedulePreviewResponse,
} from '$shared/scheduled-prompts';
import { apiPost, apiPut } from '../client.js';
import {
	previewWorkflowScheduleUpdate,
	updateWorkflowSchedule,
} from '../workflow-schedules.js';

vi.mock('../client.js', () => ({ apiPost: vi.fn(), apiPut: vi.fn() }));

const updateRequest = {
	id: 'synthetic-schedule',
	expectedRevision: 5,
	expectedWorkflowRevision: 3,
	config: {
		definitionId: 'synthetic-definition',
		revision: 4,
		target: {
			executorId: 'remote-test', projectPath: '/synthetic/updated', agentId: 'agent-b',
			projectSpec: { kind: 'project', executorId: 'remote-test', projectPath: '/synthetic/updated' },
			modelSpec: {
				kind: 'model', executorId: 'remote-test', agentId: 'agent-b', model: 'chosen',
				apiProviderId: 'provider', modelEndpointId: 'endpoint', thinkingMode: 'high',
			},
		},
		inputs: { topic: 'Updated synthetic input' },
		budget: { maxLaunches: 2 },
		schedule: { type: 'once', runAtUtc: '2029-01-01T09:00:00.000Z' },
		maxFirings: 1,
	},
} satisfies PreviewWorkflowScheduleUpdateRequest;

const updateWithDigest = {
	...updateRequest,
	configDigest: 'sha256:synthetic-updated-config',
} satisfies UpdateWorkflowScheduleRequest;

const preview: WorkflowSchedulePreviewResponse = {
	configDigest: 'sha256:synthetic-config',
	preview: {
		previewDigest: 'sha256:synthetic-plan',
		bundleDigest: 'sha256:synthetic-bundle',
		inputsDigest: 'sha256:synthetic-inputs',
		semanticsVersion: 'garcon-workflows/5 monty-1.7.0',
		actions: [],
		controllerActions: { scope: 'workspace', capabilities: [] },
		requiresBypassConfirmation: false,
		budget: { maxLaunches: 1 },
		diagnostics: [],
	},
};

function receipt(
	config: WorkflowScheduleConfig,
	id: string,
	identity: Pick<PublishedWorkflowScheduledPromptTarget, 'definitionId' | 'revision'>,
): CreateScheduledPromptResponse {
	const { target, inputs, budget, maxFirings, schedule } = config;
	const nextRunAt = schedule.type === 'once' ? schedule.runAtUtc : schedule.firstRunAtUtc;
	const scheduledPrompt = {
		id,
		enabled: true,
		schedule: { type: 'once' as const, nextRunAt },
		target: { type: 'published-workflow' as const, ...identity, target, inputs, budget, remainingFirings: maxFirings },
		prompt: 'Synthetic scheduled workflow',
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
	return { success: true, scheduledPrompt, snapshot: { revision: 6, prompts: [scheduledPrompt], runLog: [] } };
}

beforeEach(() => vi.resetAllMocks());

it('posts a schedule update preview and decodes the returned config digest and plan', async () => {
	const { signal } = new AbortController();
	const response: WorkflowSchedulePreviewResponse = { configDigest: 'sha256:synthetic-updated-config', preview: preview.preview };
	vi.mocked(apiPost).mockResolvedValueOnce(response);
	await expect(previewWorkflowScheduleUpdate(updateRequest, signal)).resolves.toEqual(response);
	expect(apiPost).toHaveBeenCalledExactlyOnceWith(
		'/api/v1/scheduled-prompts/workflows/update-preview',
		updateRequest,
		{ signal },
	);
});

it.each([
	['missing digest', null],
	['empty digest', { ...preview, configDigest: '' }],
	['malformed plan', { ...preview, preview: { ...preview.preview, previewDigest: 1 } }],
])('rejects an update preview reply with %s', async (_case, reply) => {
	vi.mocked(apiPost).mockResolvedValueOnce(reply);
	await expect(previewWorkflowScheduleUpdate(updateRequest, new AbortController().signal))
		.rejects.toThrow('Invalid workflow response at');
});

it('updates a schedule with PUT and accepts a receipt for the unchanged id and proposed revision', async () => {
	const response = receipt(updateRequest.config, updateRequest.id, {
		definitionId: updateRequest.config.definitionId,
		revision: updateRequest.config.revision,
	});
	vi.mocked(apiPut).mockResolvedValueOnce(response);
	await expect(updateWorkflowSchedule(updateWithDigest)).resolves.toEqual(response);
	expect(apiPut).toHaveBeenCalledExactlyOnceWith('/api/v1/scheduled-prompts/workflows', updateWithDigest);
	expect(apiPost).not.toHaveBeenCalled();
});

it.each([
	{ id: 'other-schedule', definitionId: updateRequest.config.definitionId, revision: updateRequest.config.revision },
	{ id: updateRequest.id, definitionId: 'other-definition', revision: updateRequest.config.revision },
	{ id: updateRequest.id, definitionId: updateRequest.config.definitionId, revision: updateRequest.expectedWorkflowRevision },
	{ id: updateRequest.id, definitionId: updateRequest.config.definitionId, revision: updateRequest.config.revision + 1 },
])('rejects a well-formed update receipt for id $id definition $definitionId revision $revision', async ({ id, definitionId, revision }) => {
	const response = receipt(updateRequest.config, id, { definitionId, revision });
	expect(normalizeCreateScheduledPromptResponse(response)).toEqual(response);
	vi.mocked(apiPut).mockResolvedValueOnce(response);
	await expect(updateWorkflowSchedule(updateWithDigest)).rejects.toThrow('Invalid workflow response at workflowSchedule');
});

it.each([null, { success: true }])('rejects a malformed update receipt %j', async (response) => {
	vi.mocked(apiPut).mockResolvedValueOnce(response);
	await expect(updateWorkflowSchedule(updateWithDigest)).rejects.toThrow('Invalid workflow response at workflowSchedule');
});

it('rejects an update receipt that lost the approved model route', async () => {
	const { config, id } = updateRequest;
	const { executorId, projectPath, agentId, projectSpec } = config.target;
	const { definitionId, revision } = config;
	const response = receipt({ ...config, target: { executorId, projectPath, agentId, projectSpec } }, id, { definitionId, revision });
	expect(normalizeCreateScheduledPromptResponse(response)).toEqual(response);
	vi.mocked(apiPut).mockResolvedValueOnce(response);
	await expect(updateWorkflowSchedule(updateWithDigest)).rejects.toThrow('Invalid workflow response at workflowSchedule');
});
