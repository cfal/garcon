import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '../drafts/workflow-draft-storage.js';
import type { WorkflowRunViewSnapshot } from '../runs/workflow-run-session.svelte.js';
import { MemoryIntentReceiptStorage } from './workflow-receipt-storage.js';
import { WorkflowWorkspace } from '../workflow-workspace.svelte.js';
import { memoryRunReceiptStorage } from '../runs/workflow-run-receipts.js';

export function workflowWorkspaceHarness(
	overrides: Partial<ConstructorParameters<typeof WorkflowWorkspace>[0]> = {},
) {
	const drafts = new Map<string, string>();
	const views = new Map<string, WorkflowRunViewSnapshot>();
	const receiptStorage = new MemoryIntentReceiptStorage();
	const receipts = receiptStorage.entries;
	const draftStorage: WorkflowDraftStorage = {
		listIds: () => [...drafts.keys()],
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (draftId) => drafts.delete(draftId),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const deps: ConstructorParameters<typeof WorkflowWorkspace>[0] = {
		validate: never,
		simulate: never,
		loadEditorRuntime: never,
		draftStorage,
		receiptStorage,
		runReceiptStorage: memoryRunReceiptStorage(),
		runViewStorage: {
			read: (runId) => views.get(runId) ?? null,
			write: (runId, snapshot) => views.set(runId, snapshot),
			remove: (runId) => views.delete(runId),
			removeAll: () => views.clear(),
		},
		runApi: {
			getRun: never,
			getBundle: never,
			decide: never,
			addItem: never,
			addOperation: never,
			stop: never,
			retry: never,
			abandon: never,
			archive: never,
			previewBudget: never,
			extendBudget: never,
		},
		listRuns: never,
		readSidebar: never,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
		...overrides,
	};
	return { workspace: new WorkflowWorkspace(deps), deps, drafts, views, receipts };
}
