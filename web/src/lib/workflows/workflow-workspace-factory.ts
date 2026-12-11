import {
	abandonWorkflowOperation,
	addWorkflowItem,
	addWorkflowOperation,
	archiveWorkflowRun,
	captureWorkflow,
	decideWorkflowOperation,
	extendWorkflowBudget,
	getWorkflowBundle,
	getWorkflowRun,
	listWorkflowRuns,
	previewWorkflowBudget,
	publishWorkflowDefinition,
	retryWorkflowOperation,
	simulateWorkflow,
	stopWorkflowRun,
	validateWorkflow,
} from '$lib/api/workflows.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { resolveFileIdentity } from '$lib/api/files.js';
import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import {
	LOCAL_STORAGE_PREFIXES,
	getLocalStorageItem,
	localStorageKeysWithPrefix,
	removeLocalStorageItem,
	removeLocalStorageItemsWithPrefix,
	setLocalStorageItem,
	workflowRunReceiptStorageKey,
	workflowRunViewStorageKey,
	workflowStartReceiptStorageKey,
} from '$lib/utils/local-persistence.js';
import {
	parseIntentReceipt,
	type WorkflowIntentReceiptStorage,
} from './launch/workflow-intent-receipt.svelte.js';
import { browserWorkflowDraftStorage } from './drafts/workflow-draft-storage.js';
import {
	parseRunViewSnapshot,
	type WorkflowRunViewStorage,
} from './runs/workflow-run-session.svelte.js';
import type { WorkflowRunReceiptStorage } from './runs/workflow-run-receipts.js';
import { WorkflowWorkspace } from './workflow-workspace.svelte.js';

const browserRunReceiptStorage: WorkflowRunReceiptStorage = {
	read: (key) => getLocalStorageItem(workflowRunReceiptStorageKey(key)),
	write: (key, value) => setLocalStorageItem(workflowRunReceiptStorageKey(key), value),
	remove: (key) => removeLocalStorageItem(workflowRunReceiptStorageKey(key)),
	keys: () => localStorageKeysWithPrefix(LOCAL_STORAGE_PREFIXES.workflowRunReceipt),
	removeAll: () => removeLocalStorageItemsWithPrefix(LOCAL_STORAGE_PREFIXES.workflowRunReceipt),
};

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

const browserStartReceiptStorage: WorkflowIntentReceiptStorage = {
	read(scope) {
		const raw = getLocalStorageItem(workflowStartReceiptStorageKey(scope));
		if (!raw) return null;
		try {
			return parseIntentReceipt(JSON.parse(raw));
		} catch {
			return null;
		}
	},
	write(scope, snapshot) {
		const key = workflowStartReceiptStorageKey(scope);
		if (snapshot) setLocalStorageItem(key, JSON.stringify(snapshot));
		else removeLocalStorageItem(key);
	},
	removeAll() {
		removeLocalStorageItemsWithPrefix(LOCAL_STORAGE_PREFIXES.workflowStartReceipt);
	},
};

export function createWorkflowWorkspace(
	settings: Pick<
		LocalSettingsStore,
		'codeEditorVimMode' | 'codeEditorWordWrap' | 'codeEditorLineNumbers' | 'codeEditorFontSize'
	>,
	files: Pick<FileSessionRegistry, 'documents' | 'open'>,
): WorkflowWorkspace {
	return new WorkflowWorkspace({
		manifest: {
			capture: captureWorkflow,
			resolveRoot: async (executorId, projectPath, relativePath) =>
				(await resolveFileIdentity({ executorId, projectPath, relativePath })).identity
					.canonicalFileRootPath,
			documents: () => Object.values(files.documents),
		},
		openFile: (request) =>
			void files.open({
				executorId: request.executorId,
				fileRootPath: request.projectPath,
				relativePath: request.relativePath,
				mode: 'code',
				origin: request.origin,
				reason: 'user-open',
				line: request.line,
				col: request.column,
			}),
		publishDefinition: publishWorkflowDefinition,
		validate: validateWorkflow,
		simulate: simulateWorkflow,
		loadEditorRuntime: () => import('./source/workflow-editor-runtime.js'),
		draftStorage: browserWorkflowDraftStorage,
		runViewStorage: browserRunViewStorage,
		startReceiptStorage: browserStartReceiptStorage,
		runReceiptStorage: browserRunReceiptStorage,
		listRuns: async (signal) => (await listWorkflowRuns(undefined, signal)).runs,
		runApi: {
			getRun: getWorkflowRun,
			getBundle: getWorkflowBundle,
			decide: decideWorkflowOperation,
			addItem: addWorkflowItem,
			addOperation: addWorkflowOperation,
			stop: stopWorkflowRun,
			retry: retryWorkflowOperation,
			abandon: abandonWorkflowOperation,
			archive: archiveWorkflowRun,
			previewBudget: previewWorkflowBudget,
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
