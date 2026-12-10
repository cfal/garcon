import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import { buildModelSources } from './model-selector-options';
import type { ModelSelectorMode } from './model-selector-types';

export function composerModelSelectorMode(
	modelCatalog: ModelCatalogStore,
	agentId: SessionAgentId,
	selectableAgentIds: readonly SessionAgentId[] = modelCatalog.getSelectableAgents(),
): ModelSelectorMode {
	const canSelectAgent = selectableAgentIds.length > 1;
	const canSelectSource = canSelectAgent || buildModelSources(modelCatalog, agentId).length > 1;
	return {
		agent: canSelectAgent ? 'select' : 'fixed',
		source: canSelectSource ? 'select' : 'hidden',
		surface: 'composer',
	};
}
