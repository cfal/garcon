import { decodeWorkflowDefaults } from '$lib/api/workflow-decoders.js';
import { stableJsonStringify } from '$shared/json';
import {
	isWorkflowSemanticsVersion,
	WORKFLOW_MAX_BUNDLE_BYTES,
	type WorkflowSemanticsVersion,
	type WorkflowRunDefaults,
} from '$shared/workflow-types';
import { isWorkflowEntryPath } from '$shared/workflow-capture';
import { canPersistBrowserData } from '$lib/utils/browser-data-lifetime.js';
import { setLocalStorageWithCacheRecovery } from '$lib/utils/local-storage-cache-recovery.js';
import {
	LOCAL_STORAGE_PREFIXES,
	getLocalStorageItem,
	localStorageKeysWithPrefix,
	removeLocalStorageItem,
	removeLocalStorageItemsWithPrefix,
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
	readonly bundleDigest?: string;
}

export interface PersistedWorkflowDraft {
	readonly version: 1;
	readonly draftId: string;
	readonly ownerKey: string | null;
	readonly title: string;
	readonly savedTitle?: string | null;
	readonly entry: string;
	readonly runDefaults?: WorkflowRunDefaults;
	readonly semanticsVersion: WorkflowSemanticsVersion;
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

export const WORKFLOW_PERSISTED_CAPTURE_BYTES = 256 * 1024;

export type WorkflowDraftWriteResult = 'saved' | 'conflict' | 'failed';

export interface WorkflowDraftStorage {
	listIds?(): readonly string[];
	read(draftId: string): PersistedWorkflowDraft | null;
	write(draft: PersistedWorkflowDraft, expected: PersistedWorkflowDraft | null): WorkflowDraftWriteResult;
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
		? {
			definitionId: source.definitionId, revision: source.revision,
			...(typeof source.bundleDigest === 'string' ? { bundleDigest: source.bundleDigest } : {}),
		}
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
		const { semanticsVersion } = value;
		if (!isWorkflowSemanticsVersion(semanticsVersion)) return null;
		if (typeof value.content !== 'string' || value.content.length > WORKFLOW_MAX_BUNDLE_BYTES) {
			return null;
		}
		const { entry } = value;
		if (typeof entry !== 'string' || !isWorkflowEntryPath(entry)) return null;
		return {
			version: 1,
			draftId,
			ownerKey: typeof value.ownerKey === 'string' ? value.ownerKey : null,
			title: typeof value.title === 'string' ? value.title : '',
			savedTitle: typeof value.savedTitle === 'string' ? value.savedTitle : null,
			entry,
			semanticsVersion,
			runDefaults: decodeWorkflowDefaults(value.runDefaults, 'draft.runDefaults'),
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

function capturedBytes(draft: PersistedWorkflowDraft): number {
	const captured = draft.manifest?.captured;
	if (!captured) return 0;
	return Object.values(captured.bundle.files).reduce((total, content) => total + content.length, 0);
}

export function boundedDraft(draft: PersistedWorkflowDraft): PersistedWorkflowDraft {
	if (!draft.manifest || capturedBytes(draft) <= WORKFLOW_PERSISTED_CAPTURE_BYTES) return draft;
	return { ...draft, manifest: { ...draft.manifest, captured: null } };
}

export function sameDraftSnapshot(left: PersistedWorkflowDraft | null, right: PersistedWorkflowDraft | null): boolean {
	if (left === right) return true;
	if (!left || !right || left.content !== right.content || left.baseline !== right.baseline) return false;
	return JSON.stringify(left) === JSON.stringify(right) || stableJsonStringify(left) === stableJsonStringify(right);
}

export const browserWorkflowDraftStorage: WorkflowDraftStorage = {
	listIds: () => localStorageKeysWithPrefix(LOCAL_STORAGE_PREFIXES.workflowDraft),
	read(draftId) {
		return parsePersistedWorkflowDraft(draftId, getLocalStorageItem(workflowDraftStorageKey(draftId)));
	},
	write(draft, expected) {
		if (!canPersistBrowserData()) return 'failed';
		try {
			const storage = globalThis.localStorage;
			if (!storage) return 'failed';
			const snapshot = boundedDraft(draft);
			const serialized = JSON.stringify(snapshot);
			if (!sameDraftSnapshot(snapshot, parsePersistedWorkflowDraft(draft.draftId, serialized))) return 'failed';
			const key = workflowDraftStorageKey(draft.draftId);
			const previous = storage.getItem(key);
			if (previous === serialized) return 'saved';
			const stored = parsePersistedWorkflowDraft(draft.draftId, previous);
			if ((previous !== null && !stored) || !sameDraftSnapshot(stored, expected)) return 'conflict';
			setLocalStorageWithCacheRecovery(storage, key, serialized);
			return storage.getItem(key) === serialized ? 'saved' : 'failed';
		} catch {
			return 'failed';
		}
	},
	remove(draftId) {
		removeLocalStorageItem(workflowDraftStorageKey(draftId));
	},
	removeAll() {
		removeLocalStorageItemsWithPrefix(LOCAL_STORAGE_PREFIXES.workflowDraft);
	},
};
