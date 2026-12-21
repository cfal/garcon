import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CreateScheduledPromptResponse, WorkflowScheduleConfig, WorkflowSchedulePreviewResponse } from '$shared/scheduled-prompts';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { localDateTimeToUtcIso } from '$lib/scheduling/local-schedule';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import WorkflowScheduleDialog from '../WorkflowScheduleDialog.svelte';

vi.mock('$lib/context', async (original) => ({
	...await original<typeof import('$lib/context')>(),
	getExecutors: () => ({ executors: [{ id: 'remote-test', label: 'Test executor' }], isReady: () => true }),
	getModelCatalog: () => ({ forExecutor: () => ({
		getSelectableAgents: () => ['shell'], getAgentLabel: () => 'Shell', refreshIfStale: async () => {},
	}) }),
	getWorkspaceContext: () => ({ current: { executorId: 'remote-test', projectPath: '/synthetic/project' } }),
	getScheduledPrompts: () => new ScheduledPromptsStore(),
}));

const endpoint = '/api/v1/scheduled-prompts';
const prepared: WorkflowPreparedRevision = {
	revision: { definitionId: 'definition-test', revision: 2, name: 'Test schedule', bundleDigest: 'sha256:bundle' },
	bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {}' } },
	program: { name: 'Test schedule', inputs: { count: 'number' }, actions: [] },
	diagnostics: [],
};
const response: WorkflowSchedulePreviewResponse = {
	configDigest: 'sha256:config', preview: {
		previewDigest: 'sha256:plan', bundleDigest: 'sha256:bundle', inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/3 monty-1.7.0', budget: { maxLaunches: 1 },
		requiresBypassConfirmation: false, actions: [], diagnostics: [],
	},
};
const fetcher = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
beforeEach(() => { fetcher.mockReset(); vi.stubGlobal('fetch', fetcher); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

async function configure() {
	const onviewschedules = vi.fn();
	render(WorkflowScheduleDialog, { prepared, onviewschedules, onclose: vi.fn() });
	await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'shell' } });
	await fireEvent.change(screen.getByRole('combobox', { name: 'Cadence' }), { target: { value: 'recurring' } });
	await fireEvent.input(screen.getByLabelText('First date'), { target: { value: '2099-02-02' } });
	await fireEvent.input(screen.getByLabelText(/^Time \(/), { target: { value: '09:15' } });
	await fireEvent.input(screen.getByLabelText('Maximum firings'), { target: { value: '2' } });
	await fireEvent.input(screen.getByLabelText('count (number)'), { target: { value: '4' } });
	return { onviewschedules, preview: screen.getByRole('button', { name: 'Preview' }), save: screen.getByRole('button', { name: 'Enable schedule' }) };
}

async function approve() {
	await fireEvent.click(await screen.findByRole('checkbox', { name: /^Approve this schedule/ }));
}

describe('published workflow schedule consent', () => {
	it('previews and submits the same exact config with an expected scheduler revision', async () => {
		fetcher.mockResolvedValueOnce(Response.json(response)).mockResolvedValueOnce(Response.json(response));
		const { onviewschedules, preview, save } = await configure();
		expect(save).toHaveProperty('disabled', true);
		await fireEvent.click(preview);
		await approve();
		expect(save).toHaveProperty('disabled', false);
		await fireEvent.input(screen.getByLabelText('Maximum firings'), { target: { value: '3' } });
		expect(save).toHaveProperty('disabled', true);
		await fireEvent.click(preview);
		await approve();
		const config: WorkflowScheduleConfig = JSON.parse(String(fetcher.mock.calls[1][1].body));
		expect(config).toEqual({
			definitionId: 'definition-test', revision: 2, name: 'Test schedule',
			target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'shell' },
			schedule: { type: 'recurring', firstRunAtUtc: localDateTimeToUtcIso('2099-02-02', '09:15'), intervalMinutes: 1440, endAtUtc: null },
			maxFirings: 3, budget: { maxLaunches: 1 }, inputs: { count: 4 },
		});
		const scheduledPrompt: CreateScheduledPromptResponse['scheduledPrompt'] = {
			id: 'schedule-test', enabled: true, name: config.name, prompt: 'Published workflow',
			createdAt: '2099-01-01T00:00:00Z', updatedAt: '2099-01-01T00:00:00Z',
			schedule: { type: 'recurring', nextRunAt: localDateTimeToUtcIso('2099-02-02', '09:15')!, intervalMinutes: 1440, endAt: null },
			target: { type: 'published-workflow', definitionId: config.definitionId, revision: config.revision, target: config.target, inputs: config.inputs, budget: config.budget, remainingFirings: 3 },
		};
		fetcher.mockResolvedValueOnce(Response.json({ snapshot: { revision: 7, prompts: [], runLog: [] }, workflowPromptIds: [] }))
			.mockResolvedValueOnce(Response.json({ success: true, scheduledPrompt, snapshot: { revision: 8, prompts: [scheduledPrompt], runLog: [] } }, { status: 201 }));
		await fireEvent.click(save);
		await waitFor(() => expect(onviewschedules).toHaveBeenCalledWith('schedule-test'));
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			[`${endpoint}/workflows/preview`, 'POST'], [`${endpoint}/workflows/preview`, 'POST'],
			[endpoint + '/details', 'GET'], [`${endpoint}/workflows`, 'POST'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[3][1].body))).toEqual({ config, configDigest: response.configDigest, expectedRevision: 7 });
	});

	it('does not resubmit a schedule with an unknown outcome', async () => {
		fetcher.mockResolvedValueOnce(Response.json(response))
			.mockResolvedValueOnce(Response.json({ snapshot: { revision: 7, prompts: [], runLog: [] }, workflowPromptIds: [] }))
			.mockRejectedValueOnce(new TypeError('Lost reply'));
		const { onviewschedules, preview, save } = await configure();
		await fireEvent.click(preview);
		await approve();
		await fireEvent.click(save);
		await screen.findByText(/^The schedule may have been enabled/);
		expect(save).toHaveProperty('disabled', true);
		expect(preview).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Open Scheduled prompts' }));
		expect(onviewschedules).toHaveBeenCalledWith();
		expect(fetcher).toHaveBeenCalledTimes(3);
	});
});
