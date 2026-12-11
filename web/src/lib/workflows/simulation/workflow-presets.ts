import type { WorkflowFixture } from '$shared/workflow-types';

export const WORKFLOW_UNTITLED_ENTRY = 'workflow.lua';

export const WORKFLOW_REVIEW_STARTER = `local writer = agent {
  id = "write", prompt = "Draft a release note about the supplied topic."
}
local fixer = agent {
  id = "fix", fork_sources = { "write", "fix" },
  prompt = "Revise the draft using the supplied feedback."
}
local review = user_decision {
  id = "review", prompt = "Approve the note or request edits.",
  choices = {
    { id = "approved" },
    { id = "changes_requested", fields = { feedback = "text" } }
  }
}

return workflow {
  name = "Review a release note",
  inputs = { topic = "text" },
  run = function(wf, inputs)
    local draft = writer:run { topic = inputs.topic }
    while true do
      local verdict = review:ask { text = draft.text }
      if verdict.choice == "approved" then return draft end
      draft = fixer:fork(draft.checkpoint, { feedback = verdict.feedback })
    end
  end
}
`;

export type WorkflowPresetId = 'approve-immediately' | 'request-changes-twice';

export interface WorkflowScenarioPreset {
	readonly id: WorkflowPresetId;
	readonly inputs: Readonly<Record<string, string>>;
	readonly fixtures: readonly WorkflowFixture[];
}

function agent(actionId: string, occurrence: number, text: string): WorkflowFixture {
	return { branchPath: [], actionId, occurrence, observation: { agent: { text } } };
}

function decision(
	occurrence: number,
	choice: string,
	fields: Record<string, string> = {},
): WorkflowFixture {
	return {
		branchPath: [],
		actionId: 'review',
		occurrence,
		observation: { decision: { choice, fields } },
	};
}

const STARTER_INPUTS = { topic: 'Synthetic release topic' };

export const WORKFLOW_SCENARIO_PRESETS: readonly WorkflowScenarioPreset[] = [
	{
		id: 'approve-immediately',
		inputs: STARTER_INPUTS,
		fixtures: [agent('write', 1, 'Synthetic draft A'), decision(1, 'approved')],
	},
	{
		id: 'request-changes-twice',
		inputs: STARTER_INPUTS,
		fixtures: [
			agent('write', 1, 'Synthetic draft A'),
			decision(1, 'changes_requested', { feedback: 'Synthetic feedback one' }),
			agent('fix', 1, 'Synthetic draft B'),
			decision(2, 'changes_requested', { feedback: 'Synthetic feedback two' }),
			agent('fix', 2, 'Synthetic draft C'),
			decision(3, 'approved'),
		],
	},
];

export function workflowPreset(id: string): WorkflowScenarioPreset | null {
	return WORKFLOW_SCENARIO_PRESETS.find((preset) => preset.id === id) ?? null;
}
