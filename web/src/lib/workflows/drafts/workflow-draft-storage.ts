import { WORKFLOW_MAX_BUNDLE_BYTES } from '$shared/workflow-types';
import { WORKFLOW_UNTITLED_ENTRY } from '../simulation/workflow-presets.js';
import {
	LOCAL_STORAGE_PREFIXES,
	getLocalStorageItem,
	removeLocalStorageItem,
	removeLocalStorageItemsWithPrefix,
	setLocalStorageItem,
	workflowDraftStorageKey,
} from '$lib/utils/local-persistence.js';
import {
	parseManifestSnapshot,
	type WorkflowManifestSnapshot,
} from '../manifest/workflow-manifest.svelte.js';
import {
	parseScenarioSnapshot,
	type WorkflowScenarioSnapshot,
} from '../simulation/workflow-scenario.svelte.js';
import {
	parseTraceViewSnapshot,
	type WorkflowTraceViewSnapshot,
} from '../trace/workflow-trace-view-state.svelte.js';

export type WorkflowEditorPane = 'source' | 'simulation';

export interface WorkflowPublishedLink {
	readonly definitionId: string;
	readonly revision: number;
}

export interface PersistedWorkflowDraft {
	readonly version: 1;
	readonly draftId: string;
	readonly ownerKey: string | null;
	readonly title: string;
	readonly entry: string;
	readonly helpers: Readonly<Record<string, string>>;
	readonly content: string;
	readonly baseline: string;
	readonly scenario: WorkflowScenarioSnapshot;
	readonly trace: WorkflowTraceViewSnapshot;
	readonly pane: WorkflowEditorPane;
	readonly sourceRatio: number;
	readonly published: WorkflowPublishedLink | null;
	readonly manifest: WorkflowManifestSnapshot | null;
}

export interface WorkflowDraftStorage {
	read(draftId: string): PersistedWorkflowDraft | null;
	write(draft: PersistedWorkflowDraft): void;
	remove(draftId: string): void;
	removeAll(): void;
}

function clampRatio(value: unknown): number {
	return typeof value === 'number' && Number.isFinite(value)
		? Math.min(0.8, Math.max(0.2, value))
		: 0.5;
}

function parseHelpers(value: unknown, entry: string): Record<string, string> {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) return {};
	const helpers: Record<string, string> = {};
	for (const [path, content] of Object.entries(value)) {
		if (path !== entry && typeof content === 'string') helpers[path] = content;
	}
	return helpers;
}

function parsePublished(value: unknown): WorkflowPublishedLink | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	return typeof source.definitionId === 'string' &&
		typeof source.revision === 'number' &&
		Number.isSafeInteger(source.revision)
		? { definitionId: source.definitionId, revision: source.revision }
		: null;
}

export function parsePersistedWorkflowDraft(
	draftId: string,
	raw: string | null,
): PersistedWorkflowDraft | null {
	if (!raw) return null;
	try {
		const value = JSON.parse(raw) as Record<string, unknown>;
		if (value?.version !== 1 || value.draftId !== draftId) return null;
		if (typeof value.content !== 'string' || value.content.length > WORKFLOW_MAX_BUNDLE_BYTES) {
			return null;
		}
		const entry =
			typeof value.entry === 'string' && value.entry ? value.entry : WORKFLOW_UNTITLED_ENTRY;
		return {
			version: 1,
			draftId,
			ownerKey: typeof value.ownerKey === 'string' ? value.ownerKey : null,
			title: typeof value.title === 'string' ? value.title : '',
			entry,
			helpers: parseHelpers(value.helpers, entry),
			content: value.content,
			baseline: typeof value.baseline === 'string' ? value.baseline : value.content,
			scenario: parseScenarioSnapshot(value.scenario) ?? { presetId: null, inputs: {}, fixtures: [] },
			trace: parseTraceViewSnapshot(value.trace) ?? { view: 'graph', selectedId: null, camera: null },
			pane: value.pane === 'simulation' ? 'simulation' : 'source',
			sourceRatio: clampRatio(value.sourceRatio),
			published: parsePublished(value.published),
			manifest: parseManifestSnapshot(value.manifest),
		};
	} catch {
		return null;
	}
}

export const browserWorkflowDraftStorage: WorkflowDraftStorage = {
	read(draftId) {
		return parsePersistedWorkflowDraft(draftId, getLocalStorageItem(workflowDraftStorageKey(draftId)));
	},
	write(draft) {
		setLocalStorageItem(workflowDraftStorageKey(draft.draftId), JSON.stringify(draft));
	},
	remove(draftId) {
		removeLocalStorageItem(workflowDraftStorageKey(draftId));
	},
	removeAll() {
		removeLocalStorageItemsWithPrefix(LOCAL_STORAGE_PREFIXES.workflowDraft);
	},
};
