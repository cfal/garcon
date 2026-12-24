import type { WorkflowPreviewResponse } from '$shared/workflow-types';

export function previewApproved(preview: WorkflowPreviewResponse): boolean {
	return (
		preview.previewDigest.trim().length > 0 &&
		preview.diagnostics.every((diagnostic) => diagnostic.severity !== 'error')
	);
}
