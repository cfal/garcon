<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import type { ExecutorSnapshot } from '$shared/executors';
	import { untrack } from 'svelte';
	import ModelSelectorPopover from '../ModelSelectorPopover.svelte';
	import { setModelCatalog } from '$lib/context';
	import type { ModelCatalogStore, ModelOption } from '$lib/agents/model-catalog-store.svelte';
	import { agentLabelFor } from '$lib/agents/agent-labels.js';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types.js';
	import {
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
	} from '$shared/agents';
	import type {
		ModelSelectorChange,
		ModelSelectorMode,
		ModelSelectorRecentOption,
		ModelSelectorValue,
	} from '../model-selector-types';
	import { THINKING_MODE_VALUES } from '$shared/chat-modes';
	import {
		findModelForSelection,
		modelValueForSelection,
		resolveModelSelection,
	} from '../../../../test/model-catalog';

	interface Props {
		value: ModelSelectorValue;
		mode: ModelSelectorMode;
		onChange: (next: ModelSelectorChange) => void;
		modelCount?: number;
		includeDuplicateModel?: boolean;
		includeEndpointModel?: boolean;
		includeManagedAgent?: boolean;
		includeDirectAgents?: boolean;
		selectableAgentIds?: readonly SessionAgentId[];
		recents?: ModelSelectorRecentOption[];
		preferRecentsOnOpen?: boolean;
		wrapInForm?: boolean;
		onFormSubmit?: () => void;
		executors?: readonly ExecutorSnapshot[];
		catalogError?: string | null;
		catalogValidated?: boolean;
		catalogRefreshing?: boolean;
		catalogEmpty?: boolean;
		catalogVersion?: number;
		claudeModelValues?: readonly string[];
		onRetryCatalog?: () => void;
	}

	let {
		value,
		mode,
		onChange,
		modelCount = 120,
		includeDuplicateModel = true,
		includeEndpointModel = false,
		includeManagedAgent = false,
		includeDirectAgents = false,
		selectableAgentIds,
		recents = [],
		preferRecentsOnOpen = false,
		wrapInForm = false,
		onFormSubmit = () => {},
		executors,
		catalogError = null,
		catalogValidated = true,
		catalogRefreshing = false,
		catalogEmpty = false,
		catalogVersion,
		claudeModelValues,
		onRetryCatalog = () => {},
	}: Props = $props();
	const executorInventory = setExecutorsTestContext(untrack(() => executors));
	export function applyExecutors(snapshot: readonly ExecutorSnapshot[]): void {
		executorInventory.applySnapshot(snapshot);
	}

	let claudeModels = $derived.by<ModelOption[]>(() => {
		const generated = claudeModelValues
			? claudeModelValues.map((value): ModelOption => ({ value, label: value }))
			: Array.from({ length: modelCount }, (_, index): ModelOption => ({
					value: `model-${index}`,
					label: `Model ${index}`,
				}));
		const withDuplicate = includeDuplicateModel
			? [...generated, { value: 'same-model', label: 'same-model' }]
			: generated;
		return includeEndpointModel
			? [
					...withDuplicate,
					{
						value: 'acme-claude:endpoint-model',
						label: 'Acme: Endpoint Model',
						rawModel: 'endpoint-model',
						apiProviderId: 'acme',
						endpointId: 'acme-claude',
						protocol: 'anthropic-messages',
					},
				]
			: withDuplicate;
	});
	let codexModels = $derived.by<ModelOption[]>(() =>
		Array.from({ length: modelCount }, (_, index): ModelOption => ({
			value: `codex-model-${index}`,
			label: `Codex Model ${index}`,
		})),
	);
	let ampModels = $derived<ModelOption[]>([{ value: 'medium', label: 'Amp Medium' }]);
	const directModelsByAgent: Record<string, ModelOption[]> = {
		[DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID]: [
			{ value: 'chat-model', label: 'Chat Model' },
		],
		[DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID]: [
			{ value: 'responses-model', label: 'Responses Model' },
		],
		[DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID]: [
			{ value: 'anthropic-model', label: 'Anthropic Model' },
		],
	};
	let selectableAgents = $derived([
		...(includeDirectAgents
			? [
					DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
					DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
					DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
				]
			: []),
		...(includeManagedAgent ? ['claude', 'codex', 'amp'] : ['claude', 'codex']),
	] as SessionAgentId[]);

	function modelsFor(agentId: string): ModelOption[] {
		if (catalogEmpty) return [];
		if (agentId === 'amp') return ampModels;
		if (agentId === 'codex') return codexModels;
		return directModelsByAgent[agentId] ?? claudeModels;
	}

	function modelForSelection(
		agentId: string,
		model: string,
		endpointId?: string | null,
	): ModelOption | null {
		return findModelForSelection(modelsFor(agentId), model, endpointId);
	}

	setModelCatalog({
		forExecutor() { return this; },
		refreshIfStale: async () => {},
		get error() {
			return catalogError;
		},
		get isValidated() {
			return catalogValidated;
		},
		get isRefreshing() {
			return catalogRefreshing;
		},
		get version() {
			return catalogVersion ?? (catalogEmpty ? 1 : 0);
		},
		forceRefresh: async () => onRetryCatalog(),
		getSelectableAgents: () => catalogEmpty ? [] : selectableAgents,
		getAgent: (agentId: string) => catalogEmpty ? null : ({
			id: agentId,
			label: agentId === 'codex' ? 'Codex' : agentId === 'amp' ? 'Amp' : 'Claude',
			description: '',
			supportsFork: agentId !== 'amp',
			supportsUpdateProjectPath: agentId !== 'amp',
			supportsImages: agentId !== 'amp',
			acceptsApiProviderEndpoints: agentId !== 'amp',
			supportedProtocols:
				agentId === 'amp'
					? []
					: agentId === 'codex'
						? ['openai-compatible']
						: ['anthropic-messages'],
			defaultModel:
				agentId === 'codex' ? 'codex-model-0' : agentId === 'amp' ? 'medium' : 'model-0',
		}),
		getAgentLabel: (agentId: string) =>
			agentLabelFor(agentId, agentId === 'amp' ? 'Amp' : 'Claude'),
		getModels: (agentId: string) => modelsFor(agentId),
		getThinkingModes: (agentId: string, model?: string) => catalogEmpty || agentId === 'amp' ? [] :
			THINKING_MODE_VALUES.filter((mode) => mode !== 'persistent' || model === 'model-0'),
		getDefaultModel: (agentId: string) => modelsFor(agentId)[0]?.value ?? '',
		getModelForSelection: modelForSelection,
		selectionFor: (agentId: string, model: string, endpointId?: string | null) =>
			resolveModelSelection(modelsFor(agentId), model, endpointId),
		selectionValueFor: (agentId: string, model: string, endpointId?: string | null) =>
			modelValueForSelection(modelsFor(agentId), model, endpointId),
		findEndpoint: (endpointId: string) => {
			if (endpointId !== 'acme-claude') return null;
			const endpoint = {
				id: 'acme-claude',
				protocol: 'anthropic-messages' as const,
				baseUrl: 'https://anthropic.example',
				defaultModel: 'endpoint-model',
				models: [],
				supportsImages: true,
				hasApiKey: true,
			};
			return {
				apiProvider: {
					id: 'acme',
					label: 'Acme',
					createdAt: '',
					updatedAt: '',
					endpoints: [endpoint],
				},
				endpoint,
			};
		},
	} as unknown as ModelCatalogStore);
</script>

{#snippet selector()}
	<ModelSelectorPopover
		{value}
		{mode}
		{onChange}
		getRecents={() => recents}
		{preferRecentsOnOpen}
		getSelectableAgentIds={selectableAgentIds ? () => selectableAgentIds! : undefined}
	/>
{/snippet}

{#if wrapInForm}
	<form
		onsubmit={(event) => {
			event.preventDefault();
			onFormSubmit();
		}}
	>
		{@render selector()}
	</form>
{:else}
	{@render selector()}
{/if}
