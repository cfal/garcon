import { describe, expect, it } from 'vitest';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { consentedBypass, previewApproved } from '../launch/workflow-preview-approval.js';

function preview(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'synthetic-1',
		actions: [],
		forkPairs: [],
		requiresBypassConfirmation: false,
		budget: { maxLaunches: 1 },
		diagnostics: [],
		...overrides,
	};
}

describe('workflow preview approval', () => {
	it('approves warnings and unverified fork pairs but not errors or refused pairs', () => {
		expect(
			previewApproved(
				preview({
					diagnostics: [{ severity: 'warning', code: 'synthetic', message: 'Synthetic warning' }],
					forkPairs: [{ sourceActionId: 'a', targetActionId: 'b', status: 'unverified' }],
				}),
				false,
			),
		).toBe(true);
		expect(
			previewApproved(preview({ diagnostics: [{ severity: 'error', code: 'synthetic', message: 'Synthetic error' }] }), true),
		).toBe(false);
		expect(
			previewApproved(preview({ forkPairs: [{ sourceActionId: 'a', targetActionId: 'b', status: 'refused' }] }), true),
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
