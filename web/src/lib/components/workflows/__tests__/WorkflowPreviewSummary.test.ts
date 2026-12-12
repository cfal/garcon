import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import WorkflowPreviewSummary from '../WorkflowPreviewSummary.svelte';

afterEach(cleanup);

function preview(): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:bundle-a',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'synthetic-1',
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
		forkPairs: [{ sourceActionId: 'write', targetActionId: 'fix', status: 'unverified' }],
		requiresBypassConfirmation: true,
		budget: { maxLaunches: 7 },
		diagnostics: [],
	};
}

describe('WorkflowPreviewSummary', () => {
	it('shows every consent-relevant setting, route and bypass level', () => {
		const rendered = render(WorkflowPreviewSummary, {
			preview: preview(),
			lastSimulationDigest: 'sha256:bundle-a',
		});
		const text = rendered.container.textContent ?? '';
		expect(rendered.container.querySelector('[data-workflow-preview-digest]')?.textContent).toContain(
			'sha256:bundle-a',
		);
		expect(
			rendered.container.querySelector('[data-workflow-preview-simulation-match]')?.getAttribute(
				'data-workflow-preview-simulation-match',
			),
		).toBe('true');
		expect(text).toContain('Budget: 7 launches');
		expect(
			[...rendered.container.querySelectorAll('tbody tr')].map((row) =>
				row.querySelector('td span:nth-child(2)')?.textContent,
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
		expect(text).toContain('write → fix');
		expect(text).toContain('unverified');
	});

	it('flags a preview whose source differs from the last simulation', () => {
		const rendered = render(WorkflowPreviewSummary, {
			preview: preview(),
			lastSimulationDigest: 'sha256:bundle-b',
		});
		expect(rendered.container.textContent).toContain('Source differs from the last simulation');
	});

	it('shows the approved child profile including denied rules and the native fork warning', () => {
		const response = preview();
		response.semanticsVersion = 'garcon-workflows/2 lua-5.4';
		response.actions[0] = { ...response.actions[0], nativePointFork: false, scriptPermissions: { mode: 'custom', rules: { read_chat: 'deny', stop_agent: 'deny', list_chats: 'allow' } } };
		response.actions[1] = { ...response.actions[1], nativePointFork: true, scriptPermissions: { mode: 'off' } };
		const warning = 'A compatible fork may carry history from an agent with fewer tool permissions into the approved destination with more permissions.';
		response.diagnostics = [{ severity: 'warning', code: 'workflow-mixed-fork-permissions', message: warning }];
		render(WorkflowPreviewSummary, { preview: response });
		expect(screen.getByText('Native checkpoint forks unavailable')).toBeTruthy();
		expect(screen.getByText(warning)).toBeTruthy();
		expect(screen.getByText('Child script permissions: off')).toBeTruthy();
		expect(screen.getByText('Child script permissions: custom')).toBeTruthy();
		expect(screen.getByText('list_chats: allow')).toBeTruthy();
		const denied = screen.getByText('Denied rules (2)').closest('details');
		expect(denied?.textContent).toContain('read_chat: deny');
		expect(denied?.textContent).toContain('stop_agent: deny');
	});
});
