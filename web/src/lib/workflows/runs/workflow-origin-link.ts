import type { WorkflowRunOrigin } from '$shared/workflow-types';

type ScheduledOrigin = Extract<WorkflowRunOrigin, { kind: 'schedule' }>;

export function workflowOriginHref(origin: ScheduledOrigin): string {
	return `/?${new URLSearchParams({ workflowSchedule: origin.scheduleId })}`;
}

export function workflowOriginFromUrl(
	params: Pick<URLSearchParams, 'getAll'>,
): Pick<ScheduledOrigin, 'kind' | 'scheduleId'> | null {
	const values = [...params.getAll('workflowSchedule'), ...params.getAll('workflowOrigin')];
	if (values.length !== 1 || !/^[A-Za-z0-9_-]{1,128}$/.test(values[0])) return null;
	return { kind: 'schedule', scheduleId: values[0] };
}
