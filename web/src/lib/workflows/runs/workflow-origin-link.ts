import type { WorkflowRunOrigin } from '$shared/workflow-types';

type AutomaticOrigin = Exclude<WorkflowRunOrigin, { kind: 'manual' }>;
export type WorkflowOriginLink =
	| { kind: 'schedule'; scheduleId: string }
	| { kind: 'pullRequest'; connectionId: string; number: number };

export function workflowOriginHref(origin: AutomaticOrigin): string {
	const query = origin.kind === 'schedule' ? new URLSearchParams({ workflowSchedule: origin.scheduleId })
		: new URLSearchParams({ workflowPrConnection: origin.repoId, workflowPrNumber: String(origin.prNumber) });
	return `/?${query}`;
}

export function workflowOriginFromUrl(params: Pick<URLSearchParams, 'getAll'>): WorkflowOriginLink | null {
	const readId = (name: string): string | null => {
		const values = params.getAll(name);
		return values.length === 1 && /^[A-Za-z0-9_-]{1,128}$/.test(values[0]) ? values[0] : null;
	};
	const scheduleId = readId('workflowSchedule');
	const connectionId = readId('workflowPrConnection');
	const rawNumber = readId('workflowPrNumber');
	const number = rawNumber && /^[1-9]\d*$/.test(rawNumber) ? Number(rawNumber) : 0;
	if (scheduleId && params.getAll('workflowPrConnection').length === 0 && params.getAll('workflowPrNumber').length === 0) {
		return { kind: 'schedule', scheduleId };
	}
	if (scheduleId || !connectionId || !Number.isInteger(number) || number < 1 || number > 0xffff_ffff) return null;
	return { kind: 'pullRequest', connectionId, number };
}
