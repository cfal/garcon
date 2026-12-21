import type { WorkflowFixture } from '$shared/workflow-types';

export const WORKFLOW_UNTITLED_ENTRY = 'workflow.py';

export const WORKFLOW_REVIEW_STARTER = String.raw`async def run(wf, inputs):
    draft = await wf.start_chat_blocking(
        "Draft a release note.", name="write", data={"topic": inputs["topic"]},
    )
    while True:
        verdict = await wf.ask(
            "Approve the note or request edits.\n" + draft["text"],
            name="review",
            choices=[{"id": "approved"}, {"id": "changes_requested", "fields": {"feedback": "text"}}],
        )
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(
            draft["checkpoint"], "Revise the draft.", name="fix", data={"feedback": verdict["feedback"]},
        )

workflow(name="Review a release note", inputs={"topic": "text"}, run=run)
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
