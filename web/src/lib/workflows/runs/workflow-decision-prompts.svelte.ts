import { validateWorkflow } from '$lib/api/workflows.js';
import type { WorkflowRunSession } from './workflow-run-session.svelte.js';

export function decisionPrompts(current: () => WorkflowRunSession | null | undefined) {
	const bundle = $derived(current()?.bundle);
	const digest = $derived(current()?.run?.bundleDigest);
	const awaiting = $derived(current()?.detail?.pending.some((item) => item.kind === 'user_decision' && !item.prompt));
	let result = $state.raw<{ digest: string; prompts: ReadonlyMap<string, string> } | null>(null);

	$effect(() => {
		const pinned = bundle;
		const expected = digest;
		if (!awaiting || !pinned || !expected || result?.digest === expected) return;
		const controller = new AbortController();
		void validateWorkflow({ bundle: pinned, draftRevision: 0 }, controller.signal)
			.then((response) => {
				if (controller.signal.aborted || response.bundleDigest !== expected || !response.program) return;
				const prompts = new Map<string, string>();
				for (const action of response.program.actions) {
					if (action.kind === 'user_decision' && action.prompt) prompts.set(action.id, action.prompt);
				}
				result = { digest: expected, prompts };
			})
			.catch(() => undefined);
		return () => controller.abort();
	});

	return {
		get(actionId: string) {
			return result && result.digest === digest ? result.prompts.get(actionId) : undefined;
		},
	};
}
