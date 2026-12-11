import {
	abandonWorkflowOperation,
	archiveWorkflowRun,
	decideWorkflowOperation,
	extendWorkflowBudget,
	getWorkflowBundle,
	getWorkflowRun,
	listWorkflowRuns,
	previewWorkflowBudget,
	retryWorkflowOperation,
	simulateWorkflow,
	stopWorkflowRun,
	validateWorkflow,
} from '$lib/api/workflows.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import {
	LOCAL_STORAGE_PREFIXES,
	getLocalStorageItem,
	removeLocalStorageItem,
	removeLocalStorageItemsWithPrefix,
	setLocalStorageItem,
	workflowRunViewStorageKey,
} from '$lib/utils/local-persistence.js';
import { browserWorkflowDraftStorage } from './drafts/workflow-draft-storage.js';
import {
	parseRunViewSnapshot,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import { WorkflowWorkspace } from './workflow-workspace.svelte.js';

const browserRunViewStorage: WorkflowRunViewStorage = {
	read(runId) {
		const raw = getLocalStorageItem(workflowRunViewStorageKey(runId));
		if (!raw) return null;
		try {
			return parseRunViewSnapshot(JSON.parse(raw));
		} catch {
			return null;
		}
	},
	write(runId, snapshot) {
		setLocalStorageItem(workflowRunViewStorageKey(runId), JSON.stringify(snapshot));
	},
	remove(runId) {
		removeLocalStorageItem(workflowRunViewStorageKey(runId));
	},
	removeAll() {
		removeLocalStorageItemsWithPrefix(LOCAL_STORAGE_PREFIXES.workflowRunView);
	},
};

export function createWorkflowWorkspace(
	settings: Pick<
		LocalSettingsStore,
		'codeEditorVimMode' | 'codeEditorWordWrap' | 'codeEditorLineNumbers' | 'codeEditorFontSize'
	>,
): WorkflowWorkspace {
	return new WorkflowWorkspace({
		validate: validateWorkflow,
		simulate: simulateWorkflow,
		loadEditorRuntime: () => import('./source/workflow-editor-runtime.js'),
		draftStorage: browserWorkflowDraftStorage,
		runViewStorage: browserRunViewStorage,
		listRuns: async (signal) => (await listWorkflowRuns(undefined, signal)).runs,
		runApi: {
			getRun: getWorkflowRun,
			getBundle: getWorkflowBundle,
			decide: decideWorkflowOperation,
			stop: stopWorkflowRun,
			retry: retryWorkflowOperation,
			abandon: abandonWorkflowOperation,
			archive: archiveWorkflowRun,
			previewBudget: (request) => previewWorkflowBudget(request),
			extendBudget: extendWorkflowBudget,
		},
		editorSettings: () => ({
			get vimMode() {
				return settings.codeEditorVimMode;
			},
			get wordWrap() {
				return settings.codeEditorWordWrap;
			},
			get showLineNumbers() {
				return settings.codeEditorLineNumbers;
			},
			get fontSize() {
				return Number.parseInt(settings.codeEditorFontSize, 10) || 12;
			},
		}),
	});
}
