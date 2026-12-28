import type { ModelCatalogStore, ModelOption } from '$lib/agents/model-catalog-store.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { effectiveExecutorId } from '$shared/executors';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import { getLocale } from '$lib/paraglide/runtime.js';
import * as m from '$lib/paraglide/messages.js';
import { buildThinkingModeOptions } from '$lib/agents/thinking-mode-options';
import { normalizeThinkingMode, type ThinkingMode } from '$shared/chat-modes';
import type {
	FilteredModelRowsResult,
	AgentSelectorGroup,
	ModelSelectorChange,
	ModelSelectorMode,
	ModelSelectorRecentOption,
	ModelSelectorRow,
	ModelSelectorValue,
	ModelSourceOption,
} from './model-selector-types';
import {
	buildAgentGroups,
	buildModelRows,
	buildModelSelectorChange,
	buildModelSources,
	currentModelValue,
	filterModelRows,
	modelDisplayLabel,
	modelSourceKeyFor,
	shouldShowSourceLabelForAgent,
	shouldShowSourcePickerForAgent,
} from './model-selector-options';

interface ModelSelectorStateOptions {
	get modelCatalog(): ModelCatalogStore;
	readonly executors?: ExecutorsStore;
	get value(): ModelSelectorValue;
	get mode(): ModelSelectorMode;
	getRecents(executorId: string): ModelSelectorRecentOption[];
	get preferRecentsOnOpen(): boolean;
	getSelectableAgentIds?(executorId: string): readonly SessionAgentId[];
	onChange: (next: ModelSelectorChange) => void | Promise<void>;
}

type ModelSelectorContentPane = 'browse' | 'recents';

interface RowsCache {
	catalogVersion: number;
	agentId: SessionAgentId;
	sourceKey: string | null;
	models: ModelOption[];
	source: ModelSourceOption | null;
	rows: ModelSelectorRow[];
}

interface SelectionView {
	agentId: SessionAgentId;
	agentLabel: string;
	modelValue: string;
	sourceKey: string | null;
	source: ModelSourceOption | null;
	selectedModel: ModelOption | null;
	modelLabelSource: ModelSourceOption | null;
	modelLabel: string;
}

let nextModelSelectorInstanceId = 0;

export class ModelSelectorState {
	readonly instanceId = nextModelSelectorInstanceId++;

	open = $state(false);
	query = $state('');
	activeSourceKey = $state<string | null>(null);
	activeModelIndex = $state(0);
	draftAgentId = $state<SessionAgentId | null>(null);
	draftExecutorId = $state<string | null>(null);
	draftModelValue = $state<string | null>(null);
	draftThinkingMode = $state<ThinkingMode | null>(null);
	contentPane = $state<ModelSelectorContentPane>('browse');
	#draftTargetChanged = $state(false);
	#draftChanged = false;
	#draftOriginExecutorId: string | null = null;

	readonly #options: ModelSelectorStateOptions;
	#sourcesCache = new WeakMap<ModelCatalogStore, {
		key: string;
		locale: string;
		sources: Map<SessionAgentId, ModelSourceOption[]>;
	}>();
	#rowsCache = new Map<string, RowsCache>();
	#rowsCacheVersion: string | null = null;
	#rowsCacheLocale: string | null = null;
	#filterCache = new WeakMap<ModelSelectorRow[], { query: string; result: FilteredModelRowsResult }>();

	constructor(options: ModelSelectorStateOptions) {
		this.#options = options;
	}

	get mode(): ModelSelectorMode {
		return this.#options.mode;
	}

	get supportedThinkingModes(): readonly ThinkingMode[] {
		return this.modelCatalog.getThinkingModes(this.agentId, this.draftSelection.modelValue);
	}

	get effortSelectionEnabled(): boolean {
		return this.mode.effort === 'select' && this.supportedThinkingModes.length > 1;
	}

	get selectionLabel(): string {
		return this.modelCatalog.getAgent(this.agentId)?.selectionLabel ?? m.model_selector_model();
	}

	get thinkingMode(): ThinkingMode {
		if (this.open && this.draftThinkingMode !== null) return this.draftThinkingMode;
		return normalizeThinkingMode(this.value.thinkingMode);
	}

	get thinkingModeOptions() {
		const supported = new Set(this.supportedThinkingModes);
		return buildThinkingModeOptions().filter((option) => supported.has(option.id));
	}

	private get selectedThinkingModeLabel(): string {
		return this.thinkingModeOptions.find((option) => option.id === this.thinkingMode)?.label ?? '';
	}

	get value(): ModelSelectorValue {
		return this.#options.value;
	}

	get modelCatalog(): ModelCatalogStore {
		return this.executorId === 'local' ? this.#options.modelCatalog : this.#options.modelCatalog.forExecutor(this.executorId);
	}

	get committedExecutorId(): string {
		return effectiveExecutorId(this.value.executorId);
	}

	get executorSelectionEnabled(): boolean {
		return this.mode.executor === 'select';
	}

	get showExecutorPicker(): boolean {
		return this.executorSelectionEnabled && this.#options.executors?.hasRemoteExecutors === true;
	}

	get executorId(): string {
		if (this.executorSelectionEnabled && this.open && this.draftExecutorId !== null) {
			return this.draftExecutorId;
		}
		return this.committedExecutorId;
	}

	get executors() {
		return this.#options.executors?.executors ?? [];
	}

	get executorReady(): boolean {
		return this.#options.executors?.isReady(this.executorId) ?? true;
	}

	get isCatalogLoading(): boolean {
		return this.executorReady && !this.modelCatalog.isValidated && !this.modelCatalog.error;
	}

	get executorLabel(): string | null {
		const executors = this.#options.executors;
		if (this.committedExecutorId !== 'local' && !executors?.hasSnapshot) return null;
		return executors?.label(this.committedExecutorId) ?? 'Local';
	}

	get draftExecutorLabel(): string {
		return this.#options.executors?.label(this.executorId) ?? 'Local';
	}
	private get committedCatalog(): ModelCatalogStore {
		return effectiveExecutorId(this.value.executorId) === 'local' ? this.#options.modelCatalog : this.#options.modelCatalog.forExecutor(this.value.executorId);
	}

	async selectExecutor(executorId: string): Promise<void> {
		if (
			!this.executorSelectionEnabled ||
			!this.open ||
			executorId === this.executorId ||
			!this.#options.executors?.isReady(executorId)
		) return;
		this.draftExecutorId = executorId;
		this.#draftTargetChanged = true;
		this.#draftChanged = true;
		this.draftModelValue = '';
		this.activeSourceKey = null;
		this.query = '';
		this.#rowsCache.clear();
		this.showBrowsePane();
		const catalog = this.modelCatalog;
		await catalog.refreshIfStale();
		if (!this.open || this.executorId !== executorId) return;
		if (!this.selectableAgentIds.includes(this.agentId)) this.draftAgentId = this.selectableAgentIds[0] ?? null;
		this.resetActiveModelIndex();
	}

	reconcileExecutor(): void {
		if (this.open && this.#draftOriginExecutorId !== this.committedExecutorId) this.discardAndClose();
	}

	get selectableAgentIds(): readonly SessionAgentId[] {
		const available = this.modelCatalog.getSelectableAgents();
		const allowed = this.#options.getSelectableAgentIds?.(this.executorId);
		return allowed ? available.filter((id) => allowed.includes(id)) : available;
	}

	get agentGroups(): AgentSelectorGroup[] {
		return buildAgentGroups(this.modelCatalog, this.selectableAgentIds);
	}

	get recentOptions(): ModelSelectorRecentOption[] {
		if (this.mode.surface !== 'composer' || this.mode.agent !== 'select') return [];
		const selectable = new Set(this.selectableAgentIds);
		return this.#options.getRecents(this.executorId).filter((recent) => effectiveExecutorId(recent.executorId) === this.executorId && selectable.has(recent.agentId));
	}

	get isRecentsPaneActive(): boolean {
		return this.contentPane === 'recents';
	}

	isRecentSelected(recent: ModelSelectorRecentOption): boolean {
		if (!this.value.model) return false;
		const selection = this.committedSelection;
		const selectedModel = selection.selectedModel;
		return (
			effectiveExecutorId(recent.executorId) === effectiveExecutorId(this.value.executorId) &&
			recent.agentId === selection.agentId &&
			recent.modelValue === selection.modelValue &&
			recent.apiProviderId === (selectedModel?.apiProviderId ?? null) &&
			recent.modelEndpointId === (selectedModel?.endpointId ?? null) &&
			recent.modelProtocol === (selectedModel?.protocol ?? null)
		);
	}

	get agentId(): SessionAgentId {
		return this.draftSelection.agentId;
	}

	get agentLabel(): string {
		return this.draftSelection.agentLabel;
	}

	get sources(): ModelSourceOption[] {
		return this.sourcesFor(this.agentId);
	}

	get shouldShowSourcePicker(): boolean {
		return this.shouldShowSourcePickerFor(this.agentId);
	}

	shouldShowSourcePickerFor(agentId: SessionAgentId): boolean {
		if (this.mode.source !== 'select') return false;
		return shouldShowSourcePickerForAgent(this.modelCatalog, agentId, this.sourcesFor(agentId));
	}

	sourcesFor(agentId: SessionAgentId, catalog = this.modelCatalog, executorId = this.executorId): ModelSourceOption[] {
		const catalogVersion = catalog.version ?? 0;
		const locale = getLocale();
		const catalogKey = `${executorId}\0${catalogVersion}`;
		let entry = this.#sourcesCache.get(catalog);
		if (entry?.key !== catalogKey || entry.locale !== locale) {
			entry = { key: catalogKey, locale, sources: new Map() };
			this.#sourcesCache.set(catalog, entry);
		}

		const cached = entry.sources.get(agentId);
		if (cached) return cached;

		const sources = buildModelSources(catalog, agentId);
		entry.sources.set(agentId, sources);
		return sources;
	}

	#sourceKeyForModel(
		agentId: SessionAgentId,
		modelValue: string,
		modelEndpointId?: string | null,
	): string | null {
		const selectedModel = this.modelCatalog.getModelForSelection(
			agentId,
			modelValue,
			modelEndpointId,
		);
		if (selectedModel) return modelSourceKeyFor(agentId, selectedModel);
		return this.sourcesFor(agentId)[0]?.key ?? null;
	}

	get sourceKey(): string | null {
		return this.draftSelection.sourceKey;
	}

	get source(): ModelSourceOption | null {
		return this.draftSelection.source;
	}

	get availableModels(): ModelOption[] {
		if (!this.executorReady) return [];
		if (this.mode.source === 'hidden') return this.modelCatalog.getModels(this.agentId);
		return this.source?.models ?? [];
	}

	get currentModelValue(): string {
		return this.draftSelection.modelValue;
	}

	get selectedModel(): ModelOption | null {
		return this.draftSelection.selectedModel;
	}

	get selectedModelLabel(): string {
		return this.draftSelection.modelLabel;
	}

	get committedModelValueForVisibleRows(): string {
		if (!this.value.model) return '';
		return this.#committedModelValueFor(this.agentId, this.sourceKey) ?? '';
	}

	private get modelRows(): ModelSelectorRow[] {
		const catalogVersion = this.modelCatalog.version ?? 0;
		const locale = getLocale();
		const catalogKey = `${this.executorId}\0${catalogVersion}`;
		if (this.#rowsCacheVersion !== catalogKey || this.#rowsCacheLocale !== locale) {
			this.#rowsCache.clear();
			this.#rowsCacheVersion = catalogKey;
			this.#rowsCacheLocale = locale;
		}

		const models = this.availableModels;
		const source = this.modelLabelSource;
		const sourceKey = this.sourceKey;
		const cacheKey = this.#rowsCacheKey(this.agentId, sourceKey, source);
		const cached = this.#rowsCache.get(cacheKey);

		if (
			cached &&
			cached.catalogVersion === catalogVersion &&
			cached.agentId === this.agentId &&
			cached.sourceKey === sourceKey &&
			cached.models === models &&
			cached.source === source
		) {
			return cached.rows;
		}

		const rows = buildModelRows(models, source);
		this.#rowsCache.set(cacheKey, {
			catalogVersion,
			agentId: this.agentId,
			sourceKey,
			models,
			source,
			rows,
		});
		return rows;
	}

	get filteredModelRows(): FilteredModelRowsResult {
		const rows = this.modelRows;
		const query = this.query;
		const cached = this.#filterCache.get(rows);
		if (cached?.query === query) return cached.result;

		const result = filterModelRows(rows, query);
		this.#filterCache.set(rows, { query, result });
		return result;
	}

	private get activeModelRow(): ModelSelectorRow | null {
		return this.filteredModelRows.items[this.activeModelIndex] ?? null;
	}

	get modelLabelSource(): ModelSourceOption | null {
		return this.draftSelection.modelLabelSource;
	}

	get triggerTitle(): string {
		const committed = this.committedSelection;
		return [
			this.executorSelectionEnabled ? this.executorLabel : '',
			committed.agentLabel,
			this.#visibleSourceFor(committed)?.label,
			committed.modelLabel,
			this.effortSelectionEnabled ? this.selectedThinkingModeLabel : '',
		]
			.filter(Boolean)
			.join(' / ');
	}

	draftSelection: SelectionView = $derived.by(() => {
		const useCommittedTarget = !this.open ||
			(!this.#draftTargetChanged && this.executorId === this.committedExecutorId);
		const agentId = this.open && !useCommittedTarget && this.draftAgentId
			? this.draftAgentId
			: this.value.agentId;
		const modelValue = useCommittedTarget
			? currentModelValue(this.modelCatalog, this.value)
			: this.draftModelValue ?? '';
		return this.#selectionView({
			agentId,
			modelValue,
			modelEndpointId: useCommittedTarget ? this.value.modelEndpointId : null,
			sourceKey: useCommittedTarget ? null : this.activeSourceKey,
		});
	});

	committedSelection: SelectionView = $derived.by(() => {
		const catalog = this.committedCatalog;
		const modelValue = currentModelValue(catalog, this.value);
		const selectedModel = catalog.getModelForSelection(this.value.agentId, modelValue, this.value.modelEndpointId);
		const sources = this.sourcesFor(this.value.agentId, catalog, this.committedExecutorId);
		const sourceKey = selectedModel ? modelSourceKeyFor(this.value.agentId, selectedModel) : null;
		const source = sources.find((item) => item.key === sourceKey) ?? null;
		const modelLabelSource = shouldShowSourceLabelForAgent(catalog, this.value.agentId, source, sources) ? source : null;
		return { agentId: this.value.agentId, agentLabel: catalog.getAgentLabel(this.value.agentId), modelValue,
			sourceKey, source, selectedModel, modelLabelSource, modelLabel: modelDisplayLabel(selectedModel, modelValue, modelLabelSource) };
	});

	openDraft(): void {
		if (this.open) return;
		this.open = true;
		this.query = '';
		this.contentPane = this.#options.preferRecentsOnOpen && this.recentOptions.length > 1 ? 'recents' : 'browse';
		this.#startDraftFromValue();
		this.resetActiveModelIndex();
		if (this.executorReady) void this.modelCatalog.refreshIfStale();
	}

	commitAndClose(): void {
		if (!this.open) return;
		this.#commitDraftSelection();
		this.#finishClose();
	}

	discardAndClose(): void {
		if (!this.open) return;
		this.#finishClose();
	}

	#finishClose(): void {
		this.open = false;
		this.query = '';
		this.activeModelIndex = 0;
		this.contentPane = 'browse';
		this.#clearDraft();
	}

	showRecentsPane(): void {
		if (this.recentOptions.length === 0) return;
		this.query = '';
		this.contentPane = 'recents';
	}

	showBrowsePane(): void {
		this.contentPane = 'browse';
	}

	setQuery(query: string): void {
		this.query = query;
		this.resetActiveModelIndex();
	}

	resetActiveModelIndex(): void {
		const rows = this.filteredModelRows.items;
		const selectedIndex = rows.findIndex((row) => row.value === this.currentModelValue);
		this.activeModelIndex = selectedIndex >= 0 ? selectedIndex : 0;
	}

	moveActiveModel(delta: number): void {
		const rows = this.filteredModelRows.items;
		if (rows.length === 0) return;
		this.activeModelIndex = Math.min(Math.max(this.activeModelIndex + delta, 0), rows.length - 1);
	}

	setActiveModelIndex(index: number): void {
		const rows = this.filteredModelRows.items;
		if (rows.length === 0) {
			this.activeModelIndex = 0;
			return;
		}
		this.activeModelIndex = Math.min(Math.max(index, 0), rows.length - 1);
	}

	handleModelKeydown(event: KeyboardEvent, visiblePageSize: number): boolean {
		const rows = this.filteredModelRows.items;
		if (rows.length === 0) return false;

		if (event.key === 'ArrowDown') {
			this.moveActiveModel(1);
			return true;
		}
		if (event.key === 'ArrowUp') {
			this.moveActiveModel(-1);
			return true;
		}
		if (event.key === 'Home') {
			this.setActiveModelIndex(0);
			return true;
		}
		if (event.key === 'End') {
			this.setActiveModelIndex(rows.length - 1);
			return true;
		}
		if (event.key === 'PageDown') {
			this.moveActiveModel(Math.max(1, visiblePageSize - 1));
			return true;
		}
		if (event.key === 'PageUp') {
			this.moveActiveModel(-Math.max(1, visiblePageSize - 1));
			return true;
		}
		if (event.key === 'Enter') {
			const row = this.activeModelRow;
			if (row) this.selectModel(row.value);
			return true;
		}

		return false;
	}

	selectAgent(agentId: SessionAgentId): void {
		if (!this.isAgentSelectable(agentId)) return;
		this.showBrowsePane();
		if (agentId === this.agentId) return;
		const currentSourceKey = this.sourceKey;
		this.#draftTargetChanged = true;
		this.#draftChanged = true;
		const sources = this.sourcesFor(agentId);
		const source = sources.find((entry) => entry.key === currentSourceKey) ?? sources[0] ?? null;
		const modelValue = this.#committedModelValueFor(agentId, source?.key ?? null);
		this.query = '';
		this.#setDraftSelection(agentId, modelValue, source?.key ?? null);
		this.resetActiveModelIndex();
	}

	selectSource(sourceKey: string): void {
		this.showBrowsePane();
		if (sourceKey === this.sourceKey) return;
		const agentId = this.agentId;
		const sources = this.sources;
		this.#draftTargetChanged = true;
		this.#draftChanged = true;
		const source = sources.find((entry) => entry.key === sourceKey) ?? null;
		const modelValue = this.#committedModelValueFor(agentId, source?.key ?? null);
		this.query = '';
		this.#setDraftSelection(agentId, modelValue, source?.key ?? null);
		this.resetActiveModelIndex();
	}

	selectModel(modelValue: string): void {
		this.showBrowsePane();
		const agentId = this.agentId;
		const sourceKey = this.sourceKey;
		this.#draftTargetChanged = true;
		this.#draftChanged = true;
		this.#setDraftSelection(agentId, modelValue, sourceKey);
		this.resetActiveModelIndex();
		if (!this.effortSelectionEnabled) {
			this.#commitDraftSelection();
			this.#finishClose();
		}
	}

	selectThinkingMode(thinkingMode: ThinkingMode): void {
		if (!this.effortSelectionEnabled) return;
		this.#draftChanged = true;
		this.draftThinkingMode = normalizeThinkingMode(thinkingMode);
		this.#commitDraftSelection();
		this.#finishClose();
	}

	selectRecent(recent: ModelSelectorRecentOption): void {
		if (!this.executorReady || effectiveExecutorId(recent.executorId) !== this.executorId) return;
		if (!this.isAgentSelectable(recent.agentId)) return;
		if (this.effortSelectionEnabled) {
			this.#draftTargetChanged = true;
			this.#draftChanged = true;
			this.#setDraftSelection(
				recent.agentId,
				recent.modelValue,
				this.#sourceKeyForModel(recent.agentId, recent.modelValue, recent.modelEndpointId),
			);
			this.showBrowsePane();
			return;
		}
		void this.#options.onChange({
			executorId: this.executorId,
			agentId: recent.agentId,
			modelValue: recent.modelValue,
			model: recent.model,
			apiProviderId: recent.apiProviderId,
			modelEndpointId: recent.modelEndpointId,
			modelProtocol: recent.modelProtocol,
		});
		this.#finishClose();
	}

	emit(agentId: SessionAgentId, modelValue: string, thinkingMode?: ThinkingMode): void {
		if (!this.executorReady || !this.isAgentSelectable(agentId)) return;
		let next = buildModelSelectorChange(this.modelCatalog, agentId, modelValue);
		if (!next) return;
		const effortOnlyChange =
			this.executorId === effectiveExecutorId(this.value.executorId) &&
			agentId === this.value.agentId &&
			modelValue === currentModelValue(this.modelCatalog, this.value);
		if (effortOnlyChange && this.value.modelEndpointId && !this.#draftTargetChanged) {
			next = {
				...next,
				model: this.value.model,
				apiProviderId: this.value.apiProviderId ?? null,
				modelEndpointId: this.value.modelEndpointId,
				modelProtocol: this.value.modelProtocol ?? null,
			};
		}
		void this.#options.onChange({
			...next,
			executorId: this.executorId,
			...(this.effortSelectionEnabled ? { thinkingMode: normalizeThinkingMode(thinkingMode) } : {}),
		});
	}

	isAgentSelectable(agentId: SessionAgentId): boolean {
		return this.#options.getSelectableAgentIds?.(this.executorId).includes(agentId) ?? true;
	}

	#commitDraftSelection(): void {
		if (!this.#draftChanged) return;
		const agentId = this.draftSelection.agentId;
		const modelValue = this.draftSelection.modelValue;
		if (!agentId || !modelValue) return;
		const committedModelValue = currentModelValue(this.modelCatalog, this.value);
		const committedThinkingMode = normalizeThinkingMode(this.value.thinkingMode);
		const draftThinkingMode = this.draftThinkingMode === 'persistent' && !this.supportedThinkingModes.includes('persistent')
			? 'none'
			: normalizeThinkingMode(this.draftThinkingMode);
		const selection = this.modelCatalog.selectionFor(
			agentId,
			modelValue,
		);
		const routingChanged = this.#draftTargetChanged && (
			selection.apiProviderId !== (this.value.apiProviderId ?? null) ||
			selection.modelEndpointId !== (this.value.modelEndpointId ?? null) ||
			selection.modelProtocol !== (this.value.modelProtocol ?? null)
		);
		if (
			this.executorId === effectiveExecutorId(this.value.executorId) &&
			agentId === this.value.agentId &&
			modelValue === committedModelValue &&
			!routingChanged &&
			(!this.effortSelectionEnabled || draftThinkingMode === committedThinkingMode)
		) {
			return;
		}
		this.emit(agentId, modelValue, draftThinkingMode);
	}

	#startDraftFromValue(): void {
		this.#draftOriginExecutorId = this.committedExecutorId;
		this.draftExecutorId = effectiveExecutorId(this.value.executorId);
		this.#draftTargetChanged = false;
		this.#draftChanged = false;
		const agentId = this.value.agentId;
		const modelValue = currentModelValue(this.modelCatalog, this.value);
		this.#setDraftSelection(
			agentId,
			modelValue,
			this.#sourceKeyForModel(agentId, modelValue, this.value.modelEndpointId),
		);
		this.draftThinkingMode = normalizeThinkingMode(this.value.thinkingMode);
	}

	#setDraftSelection(
		agentId: SessionAgentId,
		modelValue: string | null,
		sourceKey: string | null,
	): void {
		this.draftAgentId = agentId;
		this.draftModelValue = modelValue;
		this.activeSourceKey = sourceKey;
	}

	#committedModelValueFor(agentId: SessionAgentId, sourceKey: string | null): string | null {
		if (this.executorId !== effectiveExecutorId(this.value.executorId)) return null;
		if (agentId !== this.value.agentId) return null;
		const modelValue = currentModelValue(this.modelCatalog, this.value);
		if (!modelValue) return null;
		const selectedModel = this.modelCatalog.getModelForSelection(
			agentId,
			modelValue,
			this.value.modelEndpointId,
		);
		if (!selectedModel) return null;
		if (this.mode.source === 'hidden') return modelValue;
		if (!sourceKey) return null;
		return modelSourceKeyFor(agentId, selectedModel) === sourceKey ? modelValue : null;
	}

	#clearDraft(): void {
		this.draftExecutorId = null;
		this.#draftTargetChanged = false;
		this.#draftChanged = false;
		this.draftAgentId = null;
		this.draftModelValue = null;
		this.activeSourceKey = null;
		this.draftThinkingMode = null;
	}

	#selectionView(input: {
		agentId: SessionAgentId;
		modelValue: string;
		modelEndpointId?: string | null;
		sourceKey?: string | null;
	}): SelectionView {
		const agentLabel = this.modelCatalog.getAgentLabel(input.agentId);
		const sources = this.sourcesFor(input.agentId);
		let sourceKey: string | null = null;
		if (this.mode.source !== 'hidden') {
			sourceKey =
				input.sourceKey && sources.some((source) => source.key === input.sourceKey)
					? input.sourceKey
					: this.#sourceKeyForModel(input.agentId, input.modelValue, input.modelEndpointId);
		}
		const source = sourceKey ? (sources.find((entry) => entry.key === sourceKey) ?? null) : null;
		const selectedModel = this.modelCatalog.getModelForSelection(
			input.agentId,
			input.modelValue,
			input.modelEndpointId,
		);
		const modelLabelSource = this.#visibleSourceForSelection(input.agentId, source) ? source : null;
		const modelLabel = modelDisplayLabel(selectedModel, input.modelValue, modelLabelSource);
		return {
			agentId: input.agentId,
			agentLabel,
			modelValue: input.modelValue,
			sourceKey,
			source,
			selectedModel,
			modelLabelSource,
			modelLabel,
		};
	}

	#rowsCacheKey(
		agentId: SessionAgentId,
		sourceKey: string | null,
		source: ModelSourceOption | null,
	): string {
		return `${agentId}:${source ? 'source' : 'flat'}:${sourceKey ?? 'all'}`;
	}

	#visibleSourceFor(selection: SelectionView): ModelSourceOption | null {
		return selection.modelLabelSource;
	}

	#visibleSourceForSelection(
		agentId: SessionAgentId,
		source: ModelSourceOption | null,
	): ModelSourceOption | null {
		const sources = this.sourcesFor(agentId);
		return shouldShowSourceLabelForAgent(this.modelCatalog, agentId, source, sources)
			? source
			: null;
	}
}
