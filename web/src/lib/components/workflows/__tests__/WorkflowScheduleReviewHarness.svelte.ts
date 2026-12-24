import type { WorkflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';

export class ScheduleReviewWorkspace {
	ownerReady = $state(true);
	saveHeads = $state.raw<WorkflowSaveHeads | null>(null);

	constructor(api: WorkflowDefinitionApi) {
		this.saveHeads = new WorkflowSaveHeads(api);
	}

	loseAuthority(): void {
		this.saveHeads?.dispose();
		this.saveHeads = null;
		this.ownerReady = false;
	}
}
