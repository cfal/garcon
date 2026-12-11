import { vi } from 'vitest';
import type { BrowserTabsApi } from '$lib/api/browser.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import type { BrowserList, BrowserTab, BrowserTabResponse } from '$shared/browser';
import type { ExecutorSnapshot } from '$shared/executors';

export const REMOTE_ID = remoteExecutor.id;

export const browserLocal: ExecutorSnapshot = {
	...localExecutor,
	executorServices: { ...localExecutor.executorServices, browser: true },
};

export const browserRemote: ExecutorSnapshot = {
	...remoteExecutor,
	label: 'Build Server',
	executorServices: { ...remoteExecutor.executorServices, browser: true },
};

export function browserTab(overrides: Partial<BrowserTab> = {}): BrowserTab {
	return {
		tabId: 'tab-1',
		url: 'http://localhost:3000/',
		title: 'Example',
		loading: false,
		canGoBack: false,
		canGoForward: false,
		holder: 'user',
		openedBy: 'user',
		viewport: { width: 1280, height: 800, deviceScaleFactor: 1 },
		dialog: null,
		downloads: [],
		createdAtMs: 1_000,
		...overrides,
	};
}

export function browserList(overrides: Partial<BrowserList> = {}): BrowserList {
	return {
		runtimeId: 'runtime-1',
		available: true,
		unavailableReason: null,
		maxTabs: 8,
		tabs: [],
		...overrides,
	};
}

export class FakeBrowserExecutors implements Pick<
	ExecutorsStore,
	'executors' | 'label' | 'onChanged'
> {
	#executors = $state.raw<readonly ExecutorSnapshot[]>([]);
	readonly #listeners = new Set<() => void>();

	constructor(executors: readonly ExecutorSnapshot[]) {
		this.#executors = executors;
	}

	get executors(): readonly ExecutorSnapshot[] {
		return this.#executors;
	}

	label(id?: string | null): string {
		return this.#executors.find((executor) => executor.id === id)?.label ?? String(id);
	}

	onChanged(listener: () => void): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	set(executors: readonly ExecutorSnapshot[]): void {
		this.#executors = executors;
		for (const listener of [...this.#listeners]) listener();
	}
}

function tabResponse(runtimeId: string, tab: BrowserTab): BrowserTabResponse {
	return { runtimeId, tab };
}

export function fakeBrowserApi(lists: Record<string, BrowserList> = {}) {
	return {
		list: vi.fn<BrowserTabsApi['list']>(
			async (executorId: string) => lists[executorId] ?? browserList(),
		),
		open: vi.fn<BrowserTabsApi['open']>(async () => tabResponse('runtime-1', browserTab())),
		close: vi.fn<BrowserTabsApi['close']>(async (request) => ({
			runtimeId: request.runtimeId ?? 'runtime-1',
			tabId: request.tabId,
			closed: true,
		})),
		navigate: vi.fn<BrowserTabsApi['navigate']>(async (request) =>
			tabResponse(request.runtimeId ?? 'runtime-1', browserTab({ tabId: request.tabId })),
		),
		control: vi.fn<BrowserTabsApi['control']>(async (request) =>
			tabResponse(
				request.runtimeId ?? 'runtime-1',
				browserTab({ tabId: request.tabId, holder: request.action === 'take' ? 'user' : 'none' }),
			),
		),
		dialog: vi.fn<BrowserTabsApi['dialog']>(async (request) =>
			tabResponse(request.runtimeId ?? 'runtime-1', browserTab({ tabId: request.tabId })),
		),
	} satisfies BrowserTabsApi;
}
