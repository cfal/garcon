import { apiGet, apiPut } from './client.js';
import type { ProviderProxyPolicy, ProxyAgentId } from '$shared/provider-proxy';

export interface AgentProxies {
	byAgent: Partial<Record<ProxyAgentId, ProviderProxyPolicy>>;
}

function path(executorId: string) {
	return '/api/v1/agent-proxies?executorId=' + encodeURIComponent(executorId);
}

export function getAgentProxies(executorId: string) {
	return apiGet<AgentProxies>(path(executorId));
}

export function updateAgentProxy(executorId: string, agentId: ProxyAgentId, expected: ProviderProxyPolicy, proxy: ProviderProxyPolicy) {
	return apiPut<AgentProxies>(path(executorId), { agentId, expected, proxy });
}
