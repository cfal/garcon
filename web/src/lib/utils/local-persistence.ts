import { setLocalStorageWithCacheRecovery } from './local-storage-cache-recovery';
import { canPersistBrowserData } from './browser-data-lifetime';

type ValueOf<T> = T[keyof T];

export const LOCAL_STORAGE_KEYS = {
	authToken: 'bearer-token',
	fileTreeFoldersFirst: 'file-tree-folders-first',
	fileTreeColumnVisibility: 'file-tree-column-visibility-v1',
	fileTreeColumnWidths: 'file-tree-column-widths',
	fileTreeShowBreadcrumbs: 'file-tree-show-breadcrumbs',
	fileTreeShowHiddenFiles: 'file-tree-show-hidden-files',
	fileTreeShowIcons: 'file-tree-show-icons',
	fileTreeSortDirection: 'file-tree-sort-direction',
	fileTreeSortKey: 'file-tree-sort-key',
	fileTreeViewPreference: 'file-tree-view-preference',
	gitDiffDocumentFileTreeVisible: 'git.diffDocumentFileTreeVisible',
	gitComparisonPreferences: 'pref_git_comparison_ranges_v1',
	gitBranchSort: 'git.branchSort.v1',
	gitHideOtherTabFiles: 'git.hideOtherTabFiles',
	gitTreePaneWidthPx: 'git.treePaneWidthPx',
	localSettings: 'pref_local_settings',
	modelCatalog: 'pref_model_catalog_v4',
	modelCatalogLegacy: 'pref_model_catalog_v3',
	modelCatalogExecutors: 'pref_model_catalog_executors_v1',
	sidebarProjectCollapse: 'pref_sidebar_project_collapse',
	usagePreferences: 'pref_usage_v1',
	workspaceLayout: 'workspace_layout_v2',
} as const;

export const LOCAL_STORAGE_PREFIXES = {
	chatDraft: 'chat_draft_',
	workflowDraft: 'workflow_python_draft_v1_',
	workflowRunView: 'workflow_run_view_v1_',
	workflowIntentReceipt: 'workflow_intent_receipt_v1_',
	workflowRunReceipt: 'workflow_run_receipt_v1_',
} as const;

export const SESSION_STORAGE_KEYS = {
	pendingChatId: 'pendingChatId',
	terminalClientId: 'terminal_client_id_v1',
	terminalLauncherDismissed: 'terminal_launcher_dismissed_v1',
} as const;

export type ChatDraftStorageKey = `${typeof LOCAL_STORAGE_PREFIXES.chatDraft}${string}`;
export type WorkflowStorageKey =
	| `${typeof LOCAL_STORAGE_PREFIXES.workflowDraft}${string}`
	| `${typeof LOCAL_STORAGE_PREFIXES.workflowRunView}${string}`
	| `${typeof LOCAL_STORAGE_PREFIXES.workflowIntentReceipt}${string}`
	| `${typeof LOCAL_STORAGE_PREFIXES.workflowRunReceipt}${string}`;
export type LocalStorageKey =
	| ValueOf<typeof LOCAL_STORAGE_KEYS>
	| ChatDraftStorageKey
	| WorkflowStorageKey;
export type SessionStorageKey = ValueOf<typeof SESSION_STORAGE_KEYS>;

type BrowserStorageKind = 'local' | 'session';

function getBrowserStorage(kind: BrowserStorageKind): Storage | null {
	try {
		return kind === 'local' ? globalThis.localStorage : globalThis.sessionStorage;
	} catch {
		return null;
	}
}

export function chatDraftStorageKey(chatId: string): ChatDraftStorageKey {
	return `${LOCAL_STORAGE_PREFIXES.chatDraft}${chatId}`;
}

export function workflowDraftStorageKey(draftId: string): WorkflowStorageKey {
	return `${LOCAL_STORAGE_PREFIXES.workflowDraft}${draftId}`;
}

export function workflowIntentReceiptStorageKey(scope: string): WorkflowStorageKey {
	return `${LOCAL_STORAGE_PREFIXES.workflowIntentReceipt}${scope}`;
}

export function workflowRunViewStorageKey(runId: string): WorkflowStorageKey {
	return `${LOCAL_STORAGE_PREFIXES.workflowRunView}${runId}`;
}

export function workflowRunReceiptStorageKey(key: string): WorkflowStorageKey {
	return `${LOCAL_STORAGE_PREFIXES.workflowRunReceipt}${key}`;
}

export function localStorageKeysWithPrefix(
	prefix: (typeof LOCAL_STORAGE_PREFIXES)[keyof typeof LOCAL_STORAGE_PREFIXES],
): string[] {
	try {
		const storage = getBrowserStorage('local');
		if (!storage) return [];
		const keys: string[] = [];
		for (let index = 0; index < storage.length; index += 1) {
			const key = storage.key(index);
			if (key?.startsWith(prefix)) keys.push(key.slice(prefix.length));
		}
		return keys;
	} catch {
		return [];
	}
}

export function getLocalStorageItem(key: LocalStorageKey): string | null {
	try {
		return getBrowserStorage('local')?.getItem(key) ?? null;
	} catch {
		return null;
	}
}

export function setLocalStorageItem(key: LocalStorageKey, value: string): void {
	try {
		const storage = getBrowserStorage('local');
		if (storage) setLocalStorageWithCacheRecovery(storage, key, value);
	} catch {
	}
}

export function removeLocalStorageItem(key: LocalStorageKey): void {
	if (!canPersistBrowserData()) return;
	try {
		getBrowserStorage('local')?.removeItem(key);
	} catch {
	}
}

export function removeLocalStorageItemsWithPrefix(
	prefix: (typeof LOCAL_STORAGE_PREFIXES)[keyof typeof LOCAL_STORAGE_PREFIXES],
): void {
	if (!canPersistBrowserData()) return;
	try {
		const storage = getBrowserStorage('local');
		if (!storage) return;
		const keys: string[] = [];
		for (let index = 0; index < storage.length; index += 1) {
			const key = storage.key(index);
			if (key?.startsWith(prefix)) keys.push(key);
		}
		for (const key of keys) storage.removeItem(key);
	} catch {
	}
}

export function getSessionStorageItem(key: SessionStorageKey): string | null {
	try {
		return getBrowserStorage('session')?.getItem(key) ?? null;
	} catch {
		return null;
	}
}

export function setSessionStorageItem(key: SessionStorageKey, value: string): void {
	if (!canPersistBrowserData()) return;
	try {
		getBrowserStorage('session')?.setItem(key, value);
	} catch {
	}
}

export function removeSessionStorageItem(key: SessionStorageKey): void {
	if (!canPersistBrowserData()) return;
	try {
		getBrowserStorage('session')?.removeItem(key);
	} catch {
	}
}
