import {
	ModelCatalogStore,
	type AgentMetadata,
	type ModelOption,
} from '$lib/agents/model-catalog-store.svelte';
import type { AgentCatalogEntry } from '$shared/agents';
import { PERMISSION_MODE_VALUES } from '$shared/chat-modes';
import type { ResolvedModelSelection } from '$shared/start-selection';

export function nativeCatalogAgent(id: string, models: ModelOption[] = []): AgentMetadata & AgentCatalogEntry {
	return {
		id, label: id, kind: 'agent', executionPolicy: 'conversation', selectionLabel: 'Model', inputFormatByModel: {},
		supportsCompact: false, supportsFork: true, supportsForkAtMessage: true, supportsForkWhileRunning: true,
		supportsUpdateProjectPath: false, supportsSteering: false, supportsSingleQuery: true, supportsImages: true,
		fileAttachmentMimeTypes: [], acceptsApiProviderEndpoints: false, supportedProtocols: [],
		authLoginSupported: true, supportedPermissionModes: [...PERMISSION_MODE_VALUES], supportedThinkingModes: [],
		settings: [], defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
		generation: null, requiresStrictModelDiscovery: false, defaultModel: models[0]?.value ?? '', models,
	};
}

function catalogForModels(models: readonly ModelOption[]): ModelCatalogStore {
	const catalog = new ModelCatalogStore();
	catalog.agentModels = { claude: [...models] };
	return catalog;
}

export function findModelForSelection(
	models: readonly ModelOption[],
	model: string,
	modelEndpointId?: string | null,
): ModelOption | null {
	return catalogForModels(models).getModelForSelection('claude', model, modelEndpointId);
}

export function resolveModelSelection(
	models: readonly ModelOption[],
	model: string,
	modelEndpointId?: string | null,
): ResolvedModelSelection | null {
	const catalog = catalogForModels(models);
	if (typeof modelEndpointId === 'string') {
		return catalog.selectionFor('claude', model, modelEndpointId);
	}
	return catalog.selectionFor('claude', model, modelEndpointId);
}

export function modelValueForSelection(
	models: readonly ModelOption[],
	model: string,
	modelEndpointId?: string | null,
): string {
	return catalogForModels(models).selectionValueFor('claude', model, modelEndpointId);
}
