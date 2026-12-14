import { describe, expect, it } from 'vitest';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { consentedBypass, previewApproved } from '../launch/workflow-preview-approval.js';

function preview(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/3 monty-1.7.0',
		actions: [],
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
				false,
			),
		).toBe(true);
		expect(
			previewApproved(preview({ diagnostics: [{ severity: 'error', code: 'synthetic', message: 'Synthetic error' }] }), true),
		).toBe(false);
		expect(
			previewApproved(preview({ previewDigest: '' }), true),
		).toBe(false);
	});

	it('needs consent only when the preview requires bypass confirmation', () => {
		const bypass = preview({ requiresBypassConfirmation: true });
		expect(previewApproved(bypass, false)).toBe(false);
		expect(previewApproved(bypass, true)).toBe(true);
		expect(consentedBypass(bypass, true)).toBe(true);
		expect(consentedBypass(preview(), true)).toBe(false);
	});
});
