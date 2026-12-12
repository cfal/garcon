import type { WorkflowBundle, WorkflowFixture } from '$shared/workflow-types';
import type { WorkflowScenarioSnapshot } from './workflow-scenario.svelte.js';
import { WORKFLOW_REVIEW_STARTER, WORKFLOW_UNTITLED_ENTRY, workflowPreset } from './workflow-presets.js';

export interface WorkflowTemplate {
	readonly id: 'release-note' | 'auto-review';
	readonly bundle: WorkflowBundle;
	readonly scenario: WorkflowScenarioSnapshot;
}

const releaseNoteScenario = workflowPreset('approve-immediately');

const AUTO_REVIEW = `local reviewer = agent {
  id = "review",
  prompt = "Review the supplied pull request for correctness. Read only and return findings with evidence. Do not post to GitHub."
}

return workflow {
  name = "Auto-review",
  inputs = { title = "text", base = "text", head = "text" },
  run = function(wf, inputs)
    local review = reviewer:run(inputs)
    return { review = review.text }
  end
}
`;

const autoReviewFixture: WorkflowFixture = {
	branchPath: [], actionId: 'review', occurrence: 1,
	observation: { agent: { text: 'The synthetic change preserves the output order. No findings.' } },
};

export const WORKFLOW_TEMPLATES: readonly WorkflowTemplate[] = [
	{
		id: 'release-note',
		bundle: { entry: WORKFLOW_UNTITLED_ENTRY, files: { [WORKFLOW_UNTITLED_ENTRY]: WORKFLOW_REVIEW_STARTER } },
		scenario: {
			presetId: releaseNoteScenario?.id ?? null,
			inputs: releaseNoteScenario?.inputs ?? {},
			fixtures: releaseNoteScenario?.fixtures ?? [],
		},
	},
	{
		id: 'auto-review',
		bundle: { entry: WORKFLOW_UNTITLED_ENTRY, files: { [WORKFLOW_UNTITLED_ENTRY]: AUTO_REVIEW } },
		scenario: {
			presetId: null,
			inputs: { title: 'Preserve report order', base: 'main', head: 'sample-report-order' },
			fixtures: [autoReviewFixture],
		},
	},
];
