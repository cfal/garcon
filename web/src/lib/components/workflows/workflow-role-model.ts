import { isWorkflowModelSpec, type WorkflowModelSpec } from '$shared/workflow-types';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';

interface EndpointCatalog {
	findEndpoint?(id: string): { apiProvider: { id: string } } | null;
}

type RoleCatalog = EndpointCatalog &
	Pick<ModelCatalogStore, 'getModelForSelection'> &
	Partial<Pick<ModelCatalogStore, 'getModels' | 'getThinkingModes'>>;

function routeProvider(
	catalog: EndpointCatalog,
	providerId?: string | null,
	endpointId?: string | null,
) {
	return (
		providerId ?? (endpointId ? catalog.findEndpoint?.(endpointId)?.apiProvider.id : undefined)
	);
}

export function roleModelAvailable(
	catalog: RoleCatalog,
	agents: readonly string[],
	selection: WorkflowModelSpec,
): boolean {
	if (selection.agentId === 'shell' || !agents.includes(selection.agentId)) return false;
	if (
		selection.thinkingMode &&
		catalog.getThinkingModes &&
		!catalog.getThinkingModes(selection.agentId, selection.model).includes(selection.thinkingMode)
	)
		return false;
	const model = catalog.getModelForSelection(
		selection.agentId,
		selection.model,
		selection.modelEndpointId ?? null,
	);
	if (
		model &&
		routeProvider(catalog, model.apiProviderId, model.endpointId) ===
			(selection.apiProviderId ?? undefined)
	) {
		return true;
	}
	if (!selection.apiProviderId || selection.modelEndpointId) return false;
	return (
		catalog
			.getModels?.(selection.agentId)
			.some(
				(entry) =>
					(entry.rawModel === selection.model || entry.value === selection.model) &&
					routeProvider(catalog, entry.apiProviderId, entry.endpointId) === selection.apiProviderId,
			) ?? false
	);
}

export function roleModelSelection(
	next: ModelSelectorChange,
	executorId: string,
	catalog: EndpointCatalog = {},
): WorkflowModelSpec | undefined {
	if (next.executorId !== executorId) return;
	const apiProviderId = routeProvider(catalog, next.apiProviderId, next.modelEndpointId);
	const value = {
		kind: 'model',
		executorId,
		agentId: next.agentId,
		model: next.model,
		apiProviderId: apiProviderId ?? null,
		modelEndpointId: next.modelEndpointId ?? null,
		thinkingMode: next.thinkingMode ?? null,
	};
	return isWorkflowModelSpec(value) ? value : undefined;
}
