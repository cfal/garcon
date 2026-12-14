export type WorkflowSnippet = 'agent' | 'decision' | 'timer' | 'parallel';

export const WORKFLOW_SNIPPET_SIGNATURES = {
	agent: 'agent(...)',
	decision: 'user_decision(...)',
	timer: 'await wf.sleep_until(instant)',
	parallel: 'await wf.parallel({...})',
} satisfies Readonly<Record<WorkflowSnippet, string>>;

export function workflowSnippet(kind: WorkflowSnippet): string {
	switch (kind) {
		case 'agent': return 'step = agent(name="step", prompt="Write a summary.")';
		case 'decision': return 'review = user_decision(name="review", prompt="Approve this result?", choices=[{"id": "approved"}, {"id": "changes_requested"}])';
		case 'timer': return 'await wf.sleep_until(inputs["due"])';
		case 'parallel': return `async def first(branch):
        return await branch.run(step, {})
    async def second(branch):
        return await branch.run(step, {})
    results = await wf.parallel({"first": first, "second": second})`;
	}
}
