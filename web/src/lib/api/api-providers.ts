import { apiDelete, apiGet, apiPost, apiPut } from './client.js';
import {
	parseProviderEditorSnapshot,
	type ProviderEditorSnapshot,
} from '$shared/api-providers';
import type {
	ApiProviderEndpointPatch,
	ApiProviderInput,
	ApiProviderUpdateResult,
	ApiProviderCreateResult,
	CredentialEdit,
	PrivateHeadersEdit,
	ApiProviderModelDiscoveryRequest,
	ApiProviderModelDiscoveryResponse,
} from '$shared/api-providers';

export interface ApiProviderEndpointCredentialPatch {
	id: string;
	apiKey?: CredentialEdit;
	privateHeaders?: PrivateHeadersEdit;
}

export type ApiProviderUpdatePatch = Partial<Omit<ApiProviderInput, 'endpoint'>> & {
	endpoint?: ApiProviderEndpointPatch | ApiProviderEndpointCredentialPatch;
	expectedExecutorIds?: string[];
};

export async function createApiProvider(input: ApiProviderInput, executorId = 'local'): Promise<ApiProviderCreateResult> {
	return apiPost(`/api/v1/api-providers?executorId=${encodeURIComponent(executorId)}`, input);
}

export async function getApiProviderManagement(): Promise<ProviderEditorSnapshot> {
	const snapshot = parseProviderEditorSnapshot(await apiGet<unknown>('/api/v1/api-providers'));
	if (!snapshot) throw new Error('Invalid API provider response');
	return snapshot;
}

export async function updateApiProvider(
	id: string,
	input: ApiProviderUpdatePatch,
): Promise<ApiProviderUpdateResult> {
	return apiPut<ApiProviderUpdateResult>(
		`/api/v1/api-providers?id=${encodeURIComponent(id)}`,
		input,
	);
}

export async function deleteApiProvider(id: string, revision: number): Promise<void> {
	const reply = await apiDelete<{ success?: unknown } | null>(
		`/api/v1/api-providers?id=${encodeURIComponent(id)}&acknowledgeSharedImpact=true&revision=${revision}`,
	);
	if (reply?.success !== true) throw new Error('Invalid API provider response');
}

export async function testApiProvider(
	input: ApiProviderInput,
	executorId = 'local',
): Promise<ApiProviderModelDiscoveryResponse> {
	return apiPost(`/api/v1/api-providers/test?executorId=${encodeURIComponent(executorId)}`, input);
}

export async function discoverApiProviderModels(
	input: ApiProviderModelDiscoveryRequest,
	executorId = 'local',
): Promise<ApiProviderModelDiscoveryResponse> {
	return apiPost(`/api/v1/api-providers/models?executorId=${encodeURIComponent(executorId)}`, input);
}
