import { stableJsonStringify } from '$shared/json';
import type { WorkflowSimulateResponse, WorkflowTraceOperation } from '$shared/workflow-types';

export type WorkflowTraceComparison =
	| { readonly kind: 'operation'; readonly before: WorkflowTraceOperation | undefined; readonly after: WorkflowTraceOperation | undefined }
	| { readonly kind: 'outcome' | 'partial' | 'same' };

function operationEvidence(
	operation: WorkflowTraceOperation | undefined,
	identities: ReadonlyMap<string, number>,
): string | undefined {
	if (!operation) return undefined;
	const { actionId, branchPath, occurrence, kind, status, data, result } = operation;
	const forkFrom = operation.forkFrom ? identities.get(operation.forkFrom) ?? 'outside-trace' : null;
	const causes = operation.causes.map((cause) => {
		switch (cause.kind) {
			case 'completion':
			case 'choice':
				return { ...cause, operationId: identities.get(cause.operationId) ?? 'outside-trace' };
			case 'signal':
				return { kind: cause.kind, operationId: identities.get(cause.operationId) ?? 'outside-trace', signalId: cause.signalId, itemKey: cause.itemKey };
			case 'join':
				return { kind: cause.kind, members: cause.memberRefs.map((id) => identities.get(id) ?? 'outside-trace') };
			case 'entry':
				return cause;
		}
	});
	return stableJsonStringify({ actionId, branchPath, occurrence, kind, status, data, result, forkFrom, causes });
}

export function compareWorkflowTraces(
	before: WorkflowSimulateResponse,
	after: WorkflowSimulateResponse,
): WorkflowTraceComparison {
	const beforeIds = new Map(before.trace.map((operation, index) => [operation.id, index]));
	const afterIds = new Map(after.trace.map((operation, index) => [operation.id, index]));
	for (let index = 0; index < Math.max(before.trace.length, after.trace.length); index += 1) {
		const left = before.trace[index];
		const right = after.trace[index];
		if (operationEvidence(left, beforeIds) !== operationEvidence(right, afterIds)) {
			return { kind: 'operation', before: left, after: right };
		}
	}
	if (stableJsonStringify({ status: before.status, result: before.result }) !==
		stableJsonStringify({ status: after.status, result: after.result })) {
		return { kind: 'outcome' };
	}
	return { kind: before.truncated || after.truncated ? 'partial' : 'same' };
}
