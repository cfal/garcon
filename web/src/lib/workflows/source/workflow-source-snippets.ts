export type WorkflowSnippet = 'agent' | 'decision' | 'timer' | 'parallel';

export const WORKFLOW_SNIPPET_SIGNATURES = {
	agent: 'await wf.start_chat_blocking(...)',
	decision: 'await wf.ask(...)',
	timer: 'await wf.sleep_until(instant)',
	parallel: 'await wf.parallel({...})',
} satisfies Readonly<Record<WorkflowSnippet, string>>;

export function workflowSnippet(kind: WorkflowSnippet): string {
	switch (kind) {
		case 'agent': return 'step = await wf.start_chat_blocking("Write a summary.")';
		case 'decision': return 'review = await wf.ask("Approve this result?", choices=[{"id": "approved"}, {"id": "changes_requested"}])';
		case 'timer': return 'await wf.sleep_until(inputs["due"])';
		case 'parallel': return `async def first(branch):
        return await branch.start_chat_blocking("Review the changes.")
    async def second(branch):
        return await branch.start_chat_blocking("Review the changes.")
    results = await wf.parallel({"first": first, "second": second})`;
	}
}
