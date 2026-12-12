import type { WorkflowSemanticsVersion } from '$shared/workflow-types';

export function isWorkflowSemanticsVersion(value: unknown): value is WorkflowSemanticsVersion {
	return value === 'garcon-workflows/1 lua-5.4' || value === 'garcon-workflows/2 lua-5.4';
}
