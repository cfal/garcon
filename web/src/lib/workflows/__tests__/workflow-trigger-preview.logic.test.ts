import { describe, expect, it } from 'vitest';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { WorkflowTriggerPreviewState } from '../triggers/workflow-trigger-preview.svelte.js';

const safe: WorkflowPreviewResponse = {
	previewDigest: 'sha256:plan', bundleDigest: 'sha256:bundle', inputsDigest: 'sha256:inputs',
	semanticsVersion: 'garcon-workflows/5 monty-1.7.0', actions: [],
	controllerActions: { scope: 'workspace', capabilities: [] },
	requiresBypassConfirmation: false, budget: { maxLaunches: 1 }, diagnostics: [],
};
const response = { configDigest: 'sha256:config', preview: safe };
const config = { revision: 1, maxFirings: 3 };

describe('workflow trigger consent', () => {
	it('requires consent after preview of the exact configuration and rejects bypass', async () => {
		const approval = new WorkflowTriggerPreviewState(async (_request: typeof config) => response);
		await approval.preview(config);
		expect(approval.approval(config)).toBeNull();
		approval.confirm(true);
		expect(approval.approval({ maxFirings: 3, revision: 1 })).toBe(response);
		expect(approval.approval({ ...config, maxFirings: 4 })).toBeNull();
		await approval.preview(config);
		expect(approval.approval(config)).toBeNull();

		const unsafe = new WorkflowTriggerPreviewState(async (_request: typeof config) => ({
			...response, preview: { ...safe, requiresBypassConfirmation: true },
		}));
		await unsafe.preview(config);
		unsafe.confirm(true);
		expect(unsafe.approval(config)).toBeNull();
	});

	it('invalidates late preview replies when the configuration changes or closes', async () => {
		const first = Promise.withResolvers<typeof response>();
		const second = Promise.withResolvers<typeof response>();
		const approval = new WorkflowTriggerPreviewState((value: typeof config) => value.revision === 1 ? first.promise : second.promise);
		const pending = approval.preview(config);
		approval.invalidate();
		const latest = approval.preview({ ...config, revision: 2 });
		second.resolve(response);
		await latest;
		first.resolve({ ...response, configDigest: 'sha256:older' });
		await pending;
		approval.confirm(true);
		expect(approval.approval(config)).toBeNull();
		expect(approval.approval({ ...config, revision: 2 })).toBe(response);
	});

	it.each([
		{ ...response, configDigest: '' },
		{ ...response, preview: { ...safe, previewDigest: '' } },
	])('refuses consent if the server did not offer an exact grant', async (missing) => {
		const approval = new WorkflowTriggerPreviewState(async (_request: typeof config) => missing);
		await approval.preview(config);
		approval.confirm(true);
		expect(approval.approval(config)).toBeNull();
	});
});
