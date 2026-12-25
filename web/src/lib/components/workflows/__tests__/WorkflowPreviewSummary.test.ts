import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import WorkflowPreviewSummary from '../WorkflowPreviewSummary.svelte';
import WorkflowResolvedSettings from '../WorkflowResolvedSettings.svelte';

afterEach(cleanup);

function preview(): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:bundle-a',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/5 monty-1.7.0',
		actions: [
			{
				actionId: 'write',
				kind: 'agent',
				executorId: 'executor-remote',
				projectPath: '/synthetic/project',
				agentId: 'claude',
				model: 'shared-model-name',
				apiProviderId: 'provider-one',
				modelEndpointId: 'route-eu',
				thinkingMode: 'low',
				permissionMode: 'bypassPermissions',
				inherited: ['executorId', 'apiProviderId'],
				maxActivations: 1,
			},
			{
				actionId: 'fix',
				kind: 'agent',
				executorId: 'executor-remote',
				projectPath: '/synthetic/project',
				agentId: 'claude',
				model: 'shared-model-name',
				apiProviderId: 'provider-two',
				permissionMode: 'manualBypass',
				inherited: ['permissionMode'],
				maxActivations: 4,
			},
			{
				actionId: 'check',
				kind: 'shell',
				executorId: 'executor-remote',
				projectPath: '/synthetic/project',
				permissionMode: 'default',
				script: 'echo synthetic',
				inherited: [],
				maxActivations: 2,
			},
		],
		controllerActions: { scope: 'workspace', capabilities: [] },
		requiresBypassConfirmation: true,
		budget: { maxLaunches: 7 },
		diagnostics: [],
	};
}

describe('WorkflowPreviewSummary', () => {
	it('shows workspace scope and dynamic targets even with no declared steps', async () => {
		const response = preview();
		response.actions = [];
		response.requiresBypassConfirmation = false;
		response.controllerActions.used = ['listChats', 'ticketWrite'];
		response.controllerActions.capabilities = [
			'listChats',
			'captureCheckpoint',
			'searchTranscripts',
			'readChat',
			'resumeAgent',
			'stopAgent',
			'ticketRead',
			'ticketWrite',
			'schedulePrompt',
		];
		const { container } = render(WorkflowPreviewSummary, { preview: response });
		expect(container.querySelector('[data-workflow-operations]')?.textContent).toContain('List chats · Write ticket');
		const summary = screen.getByText(
			'Can read, resume and stop chats, manage tickets and schedule prompts across the workspace',
		);
		const details = summary.closest('details')!;
		expect(details.open).toBe(false);
		expect(screen.queryByText('Steps')).toBeNull();
		expect(container.querySelector('input, [role="alert"]')).toBeNull();
		await fireEvent.click(summary);
		expect(details.open).toBe(true);
		expect(details.textContent).toContain('chats on any executor');
		expect(details.querySelectorAll('li')).toHaveLength(9);
		for (const label of ['Resume chat', 'Stop chat', 'Write ticket', 'Schedule prompt']) {
			expect(details.textContent).toContain(label);
		}
	});

	it('labels unresolved model and project choices in the visible summary', () => {
		const response = preview();
		response.actions[0] = {
			actionId: 'dynamic',
			kind: 'agent',
			dynamicModel: true,
			dynamicProject: true,
			inherited: [],
			maxActivations: 1,
		};
		render(WorkflowPreviewSummary, { preview: response });
		const summary = screen.getByText(/dynamic$/).closest('summary');
		expect(summary?.textContent).toContain('Model Chosen later');
		expect(summary?.textContent).toContain('Project · Chosen later');
	});

	it('shows no limit instead of the internal activation maximum', () => {
		const response = preview();
		response.budget = {};
		response.actions[0].maxActivations = 0xffffffff;
		render(WorkflowPreviewSummary, { preview: response });
		expect(screen.getByText(/No launch limit/)).toBeTruthy();
		expect(document.body.textContent).not.toContain('4294967295');
	});

	it('summarizes direct agents by label and keeps the exact route in expanded details', async () => {
		const response = preview();
		response.actions[0].agentId = 'direct-openai-compatible';
		response.actions[1].agentId = 'direct-anthropic-compatible';
		response.actions[1].model = 'integration-anthropic-echo';
		const { container } = render(WorkflowPreviewSummary, { preview: response });
		const steps = container.querySelectorAll('li > details');
		for (const [index, label] of ['Direct (Chat Completions)', 'Direct (Anthropic)'].entries()) {
			const step = steps[index];
			const summary = step.querySelector('summary')!;
			const action = response.actions[index];
			expect(summary.textContent).toContain(label);
			expect(summary.textContent).not.toContain(action.agentId);
			expect(summary.textContent).toContain(action.model);
			expect(summary.textContent).not.toContain(action.apiProviderId);
			expect(
				summary
					.querySelector('[data-workflow-preview-permission] > span')
					?.classList.contains('block'),
			).toBe(true);
			await fireEvent.click(summary);
			expect(step.hasAttribute('open')).toBe(true);
			expect(step.textContent).toContain(action.agentId);
			expect(step.textContent).toContain(action.model);
		}
	});

	it('shows every consent-relevant setting, route and bypass level', () => {
		const rendered = render(WorkflowPreviewSummary, {
			preview: preview(),
			lastSimulationDigest: 'sha256:bundle-a',
		});
		const text = rendered.container.textContent ?? '';
		expect(
			rendered.container.querySelector('[data-workflow-preview-digest]')?.textContent,
		).toContain('sha256:bundle-a');
		expect(
			rendered.container
				.querySelector('[data-workflow-preview-simulation-match]')
				?.getAttribute('data-workflow-preview-simulation-match'),
		).toBe('true');
		expect(text).toContain('Budget: 7 launches');
		expect(rendered.container.querySelector('table, [class*="status-warning"]')).toBeNull();
		expect(rendered.container.querySelectorAll('li > details:not([open])')).toHaveLength(3);
		expect(
			[...rendered.container.querySelectorAll('[data-workflow-step-kind]')].map(
				(row) => row.textContent,
			),
		).toEqual(['Agent', 'Agent', 'Shell']);
		expect(text).toContain('executor-remote (inherited)');
		expect(text).toContain('/synthetic/project');
		expect(text).toContain('Provider provider-one (inherited)');
		expect(text).toContain('Provider provider-two');
		expect(text).toContain('Route route-eu');
		expect(text).toContain('Thinking low');
		expect(screen.getByText('Full bypass')).toBeTruthy();
		expect(screen.getByText('Manual bypass')).toBeTruthy();
		expect(text).toMatch(/Manual bypass\s*\(inherited\)/);
		expect(text).toContain('Ask for permission');
		expect(text).toContain('echo synthetic');
		expect(text).toContain('garcon-workflows/5 monty-1.7.0');
	});

	it('flags a preview whose source differs from the last simulation', () => {
		const rendered = render(WorkflowPreviewSummary, {
			preview: preview(),
			lastSimulationDigest: 'sha256:bundle-b',
		});
		expect(rendered.container.textContent).toContain('Source differs from the last simulation');
	});

	it('shows named presets and Custom rules with plain labels, treating missing rules as denied', () => {
		const response = preview();
		response.semanticsVersion = 'garcon-workflows/5 monty-1.7.0';
		response.actions[0] = {
			...response.actions[0],
			nativePointFork: false,
			scriptPermissions: { rules: { read_chats: 'allow', run_child_chats: 'ask' } },
		};
		response.actions[1] = {
			...response.actions[1],
			nativePointFork: true,
			scriptPermissions: 'off',
		};
		const warning =
			'A compatible fork may carry history from an agent with fewer tool permissions into the approved destination with more permissions.';
		response.diagnostics = [
			{ severity: 'warning', code: 'workflow-mixed-fork-permissions', message: warning },
		];
		render(WorkflowPreviewSummary, { preview: response });
		expect(screen.getByText('Native checkpoint forks unavailable')).toBeTruthy();
		expect(screen.getByText(warning)).toBeTruthy();
		expect(screen.getByText('Child script permissions: Off')).toBeTruthy();
		expect(screen.getByText('Child script permissions: Custom')).toBeTruthy();
		expect(screen.getByText('Read and search chats: Allow')).toBeTruthy();
		expect(screen.getByText('Start, resume and stop child chats: Ask')).toBeTruthy();
		const denied = screen
			.getByText(`Denied rules (${SCRIPT_PERMISSION_KEYS.length - 2})`)
			.closest('details');
		expect(denied?.textContent).toContain('Message other chats: deny');
		expect(denied?.textContent).toContain('Delete child chats: deny');
	});

	it('names preset limits and executor defaults in resolved settings summaries', () => {
		const first = render(WorkflowResolvedSettings, { settings: { scriptPermissions: 'standard' } });
		expect(screen.getByText('Child script permissions: Standard')).toBeTruthy();
		first.unmount();
		render(WorkflowResolvedSettings, { settings: {} });
		expect(screen.getByText('Use executor rules')).toBeTruthy();
	});
});
