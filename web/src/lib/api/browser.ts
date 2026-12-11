import { apiDelete, apiGet, apiPost, apiPut } from './client.js';
import {
	parseBrowserCloseResponse,
	parseBrowserList,
	parseBrowserPolicyDocument,
	parseBrowserTabResponse,
	type BrowserAgentPolicy,
	type BrowserCloseResponse,
	type BrowserControlHttpRequest,
	type BrowserDialogHttpRequest,
	type BrowserHttpTarget,
	type BrowserList,
	type BrowserNavigateHttpRequest,
	type BrowserOpenHttpRequest,
	type BrowserTabResponse,
} from '$shared/browser';

const BROWSER_PAGE_LOAD_TIMEOUT_MS = 45_000;

function invalidResponse(operation: string): Error {
	return new Error(`Invalid browser ${operation} response`);
}

function requireTab(
	value: unknown,
	operation: string,
	request: { tabId?: string; runtimeId?: string | null },
): BrowserTabResponse {
	const parsed = parseBrowserTabResponse(value);
	if (
		!parsed ||
		(request.tabId !== undefined && parsed.tab.tabId !== request.tabId) ||
		(request.runtimeId != null && parsed.runtimeId !== request.runtimeId)
	)
		throw invalidResponse(operation);
	return parsed;
}

export async function listBrowserTabs(executorId: string): Promise<BrowserList> {
	const value = await apiGet<unknown>(
		`/api/v1/browser/tabs?${new URLSearchParams({ executorId })}`,
	);
	const parsed = parseBrowserList(value);
	if (!parsed) throw invalidResponse('list');
	return parsed;
}

export async function openBrowserTab(request: BrowserOpenHttpRequest): Promise<BrowserTabResponse> {
	const value = await apiPost<unknown>('/api/v1/browser/tabs', request, {
		timeoutMs: BROWSER_PAGE_LOAD_TIMEOUT_MS,
	});
	return requireTab(value, 'open', {});
}

export async function closeBrowserTab(request: BrowserHttpTarget): Promise<BrowserCloseResponse> {
	const value = await apiDelete<unknown>('/api/v1/browser/tabs', request);
	const parsed = parseBrowserCloseResponse(value);
	if (
		!parsed ||
		parsed.tabId !== request.tabId ||
		(request.runtimeId !== null && parsed.runtimeId !== request.runtimeId)
	)
		throw invalidResponse('close');
	return parsed;
}

export async function navigateBrowserTab(
	request: BrowserNavigateHttpRequest,
): Promise<BrowserTabResponse> {
	const value = await apiPost<unknown>('/api/v1/browser/tabs/navigate', request, {
		timeoutMs: BROWSER_PAGE_LOAD_TIMEOUT_MS,
	});
	return requireTab(value, 'navigate', request);
}

export async function controlBrowserTab(
	request: BrowserControlHttpRequest,
): Promise<BrowserTabResponse> {
	const value = await apiPost<unknown>('/api/v1/browser/tabs/control', request);
	return requireTab(value, 'control', request);
}

export async function answerBrowserDialog(
	request: BrowserDialogHttpRequest,
): Promise<BrowserTabResponse> {
	const value = await apiPost<unknown>('/api/v1/browser/tabs/dialog', request);
	return requireTab(value, 'dialog', request);
}

export async function getBrowserPolicy(): Promise<BrowserAgentPolicy> {
	const parsed = parseBrowserPolicyDocument(await apiGet<unknown>('/api/v1/browser/policy'));
	if (!parsed) throw invalidResponse('policy');
	return parsed.policy;
}

export async function saveBrowserPolicy(policy: BrowserAgentPolicy): Promise<BrowserAgentPolicy> {
	const parsed = parseBrowserPolicyDocument(
		await apiPut<unknown>('/api/v1/browser/policy', { policy }),
	);
	if (!parsed) throw invalidResponse('policy');
	return parsed.policy;
}

export interface BrowserTabsApi {
	list: typeof listBrowserTabs;
	open: typeof openBrowserTab;
	close: typeof closeBrowserTab;
	navigate: typeof navigateBrowserTab;
	control: typeof controlBrowserTab;
	dialog: typeof answerBrowserDialog;
}

export const browserTabsApi: BrowserTabsApi = {
	list: listBrowserTabs,
	open: openBrowserTab,
	close: closeBrowserTab,
	navigate: navigateBrowserTab,
	control: controlBrowserTab,
	dialog: answerBrowserDialog,
};

export interface BrowserPolicyApi {
	read: typeof getBrowserPolicy;
	save: typeof saveBrowserPolicy;
}

export const browserPolicyApi: BrowserPolicyApi = {
	read: getBrowserPolicy,
	save: saveBrowserPolicy,
};
