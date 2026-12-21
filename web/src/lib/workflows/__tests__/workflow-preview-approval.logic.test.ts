import { describe, expect, it } from 'vitest';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { previewApproved } from '../launch/workflow-preview-approval.js';

function preview(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/4 monty-1.7.0',
		actions: [],
		controllerActions: { scope: 'workspace', capabilities: [] },
		requiresBypassConfirmation: false,
		budget: { maxLaunches: 1 },
		diagnostics: [],
		...overrides,
	};
}

describe('workflow preview approval', () => {
	it('approves warnings and blocks errors', () => {
		expect(
			previewApproved(
				preview({
					diagnostics: [{ severity: 'warning', code: 'synthetic', message: 'Synthetic warning' }],
				}),
			),
		).toBe(true);
		expect(
			previewApproved(preview({ diagnostics: [{ severity: 'error', code: 'synthetic', message: 'Synthetic error' }] })),
		).toBe(false);
		expect(
			previewApproved(preview({ previewDigest: '' })),
		).toBe(false);
	});

	it('allows the labeled bypass action without a second confirmation', () => {
		expect(previewApproved(preview({ requiresBypassConfirmation: true }))).toBe(true);
	});
});
