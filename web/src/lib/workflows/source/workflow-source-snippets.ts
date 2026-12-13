import { WORKFLOW_SEMANTICS_V2, type WorkflowSemanticsVersion } from '$shared/workflow-types';

export type WorkflowSnippet = 'agent' | 'decision' | 'timer' | 'parallel';

export const WORKFLOW_SNIPPET_SIGNATURES = {
	agent: 'agent { ... }',
	decision: 'user_decision { ... }',
	timer: 'wf:sleep_until(instant)',
	parallel: 'wf:parallel { ... }',
} satisfies Readonly<Record<WorkflowSnippet, string>>;

export function workflowSnippet(kind: WorkflowSnippet, version: WorkflowSemanticsVersion | undefined): string | null {
	const v2 = version === WORKFLOW_SEMANTICS_V2;
	const name = v2 ? 'name' : 'id';
	switch (kind) {
		case 'agent': return `local step = agent { ${name} = "step", prompt = "Write a summary." }`;
		case 'decision': return `local review = user_decision {\n  ${name} = "review",\n  prompt = "Approve this result?",\n  choices = { { id = "approved" }, { id = "changes_requested" } }\n}`;
		case 'timer': return v2 ? 'wf:sleep_until(inputs.due)' : null;
		case 'parallel': return 'local results = wf:parallel {\n  first = function() return step:run({}).text end,\n  second = function() return step:run({}).text end\n}';
	}
}
