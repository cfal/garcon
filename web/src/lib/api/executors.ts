import { apiDelete, apiGet, apiPatch, apiPost } from './client.js';
import { isRecord } from '$shared/json';
import {
	parseBrowserCreatedExecutor,
	parseBrowserExecutorConnection,
	parseExecutors,
	type BrowserCreatedExecutor,
	type BrowserExecutorConnection,
	type CreateExecutorRequest,
	type ExecutorSnapshot,
	type UpdateExecutorRequest,
} from '$shared/executors';

function executorsResponse(value: unknown): readonly ExecutorSnapshot[] {
	const executors = isRecord(value) ? parseExecutors(value.executors) : null;
	if (!executors) throw new Error('Invalid executors response');
	return executors;
}

export async function getExecutors(): Promise<readonly ExecutorSnapshot[]> {
	return executorsResponse(await apiGet<unknown>('/api/v1/executors'));
}

export async function createExecutor(request: CreateExecutorRequest): Promise<BrowserCreatedExecutor> {
	const created = parseBrowserCreatedExecutor(await apiPost<unknown>('/api/v1/executors', request));
	if (!created) throw new Error('Invalid executor response');
	return created;
}

export async function updateExecutor(id: string, request: UpdateExecutorRequest): Promise<readonly ExecutorSnapshot[]> {
	return executorsResponse(await apiPatch<unknown>(`/api/v1/executors/${encodeURIComponent(id)}`, request));
}

export async function removeExecutor(id: string): Promise<readonly ExecutorSnapshot[]> {
	return executorsResponse(await apiDelete<unknown>(`/api/v1/executors/${encodeURIComponent(id)}`));
}

export async function getExecutorConnection(id: string): Promise<BrowserExecutorConnection> {
	const connection = parseBrowserExecutorConnection(
		await apiGet<unknown>(`/api/v1/executors/${encodeURIComponent(id)}/connection`),
	);
	if (!connection) throw new Error('Invalid executor connection response');
	return connection;
}
