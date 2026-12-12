import type { WorkflowPreviewResponse } from '$shared/workflow-types';

export function consentedBypass(preview: WorkflowPreviewResponse, confirmBypass: boolean): boolean {
	return preview.requiresBypassConfirmation && confirmBypass;
}

export function previewApproved(preview: WorkflowPreviewResponse, confirmBypass: boolean): boolean {
	return (
		preview.previewDigest.trim().length > 0 &&
		preview.diagnostics.every((diagnostic) => diagnostic.severity !== 'error') &&
		preview.forkPairs.every((pair) => pair.status !== 'refused') &&
		(!preview.requiresBypassConfirmation || confirmBypass)
	);
}
