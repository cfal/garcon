import {
	createApiProvider,
	discoverApiProviderModels,
	testApiProvider,
	updateApiProvider,
	type ApiProviderEndpointCredentialPatch,
	type ApiProviderUpdatePatch,
} from '$lib/api/api-providers.js';
import type { ModelCatalogStore, ModelOption } from '$lib/agents/model-catalog-store.svelte.js';
import type { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte.js';
import { isControllerRefusal } from '$lib/api/client.js';
import * as m from '$lib/paraglide/messages.js';
import { apiProviderTemplate, type ApiProviderTemplateId } from '$shared/api-provider-templates';
import {
	type ApiProtocol,
	type ApiProviderEndpointCatalogEntry,
	type ApiProviderEndpointInput,
	type ApiProviderEndpointPatch,
	type ApiProviderInput,
	type ApiProviderUpdateResult,
	type CredentialEdit,
	type ModelDiscoveryKind,
	type OpenAiEndpointCapabilities,
	type ProviderEditorSnapshot,
} from '$shared/api-providers';

import type { ProviderProxyPolicy } from '$shared/provider-proxy';
import type { ApiKeyProviderDraft } from './api-key-provider';

interface DialogOptions {
	readonly modelCatalog: Pick<ModelCatalogStore, 'executorId' | 'forceRefresh'>;
	readonly providers: Pick<ApiProvidersStore, 'snapshot' | 'findEndpoint' | 'isAssigned' | 'executorIdsFor' | 'invalidate' | 'refresh' | 'settle' | 'changesPaused' | 'trackSave' | 'reportUnknownOutcome'>;
	isExecutorReady: () => boolean;
	getProtocol: () => ApiProtocol;
	getEndpointId: () => string | null;
	getTemplateId?: () => ApiProviderTemplateId;
	getDuplicate?: () => boolean;
	getInitialKeyDraft?: () => ApiKeyProviderDraft | undefined;
	onSaved?: () => void;
}

export type ApiKeyStatus = 'not-configured' | 'configured' | 'replacement' | 'removal';

const SAVE_UNCONFIRMED_ERROR =
	'Save could not be confirmed. Close this editor and reload providers before trying again.';

const PROFILE_CHANGED_ERROR =
	'This profile or its executor access changed while it was open. Reopen it to check the connection again.';

export class ApiProviderEndpointDialogState {
	open = $state(false);
	proxy = $state.raw<ProviderProxyPolicy>({ mode: 'inherit' });
	templateId = $state<ApiProviderTemplateId>('custom');
	label = $state('');
	baseUrl = $state('');
	#apiKey = $state('');
	configuredHeaderNames = $state.raw<readonly string[]>([]);
	defaultModel = $state('');
	modelsText = $state('');
	supportsImages = $state(false);
	modelDiscovery = $state<ModelDiscoveryKind>('none');
	openAiCapabilities = $state<OpenAiEndpointCapabilities>({
		chatCompletions: true,
		responses: false,
	});
	isSaving = $state(false);
	isInitializing = $state(false);
	isTesting = $state(false);
	isFetchingModels = $state(false);
	error = $state<string | null>(null);
	testMessage = $state<string | null>(null);
	apiProviderId = $state<string | null>(null);
	revision = $state<number | undefined>();
	executorIds = $state<string[]>([]);
	#savedExecutorIds = $state.raw<string[]>([]);
	#savedLabel = '';
	#savedEndpoint = '';
	#savedModels = '';
	#savedBaseUrl = $state('');
	#savedProxy: ProviderProxyPolicy = { mode: 'inherit' };
	#saveUnconfirmed = $state(false);
	#duplicateRequiresApiKey = $state(false);
	#savedKeyConfigured = $state(false);
	#keyRemovalRequested = $state(false);
	#headerRemovalRequested = $state(false);
	#savedEndpointId = $state<string | null>(null);
	#profileListed = $state(false);
	#unlistedSnapshot = $state.raw<ProviderEditorSnapshot | null>(null);
	#endpointMissing = $state(false);
	#contextVersion = 0;
	#probeVersion = 0;
	#loadVersion = 0;

	constructor(private readonly options: DialogOptions) {}

	get apiKey(): string {
		return this.#apiKey;
	}

	set apiKey(value: string) {
		if (this.isSaving || this.isInitializing || this.#saveUnconfirmed || this.profileOutdated || this.#endpointMissing) return;
		if (value === this.#apiKey) return;
		this.clearProbeResults();
		this.#apiKey = value;
	}

	get protocol(): ApiProtocol {
		return this.options.getProtocol();
	}

	get endpointId(): string | null {
		return this.options.getEndpointId();
	}

	get accessExecutorIds(): string[] {
		return [...new Set([...this.#savedExecutorIds, ...this.executorIds])];
	}

	get profileOutdated(): boolean {
		if (!this.apiProviderId || !this.#savedEndpointId || this.isSaving || this.#saveUnconfirmed) return false;
		const found = this.options.providers.findEndpoint(this.#savedEndpointId);
		if (!found) return this.#profileListed || this.options.providers.snapshot !== this.#unlistedSnapshot;
		return this.revision !== undefined && found.apiProvider.revision > this.revision;
	}

	get visibleError(): string | null {
		return this.profileOutdated ? m.settings_api_provider_dialog_profile_outdated() : this.error;
	}

	get apiKeyPlaceholder(): string {
		if (this.templateId === 'alibaba-cloud')
			return m.settings_api_provider_dialog_api_key_placeholder_alibaba_cloud();
		if (this.templateId === 'fireworks')
			return m.settings_api_provider_dialog_api_key_placeholder_fireworks();
		if (this.templateId === 'gemini')
			return m.settings_api_provider_dialog_api_key_placeholder_gemini();
		if (this.templateId === 'openrouter')
			return m.settings_api_provider_dialog_api_key_placeholder_openrouter();
		if (this.templateId === 'together')
			return m.settings_api_provider_dialog_api_key_placeholder_together();
		if (this.templateId === 'zai') return m.settings_api_provider_dialog_api_key_placeholder_zai();
		if (this.templateId === 'ollama' && !this.#duplicateRequiresApiKey)
			return m.settings_api_provider_dialog_api_key_placeholder_ollama();
		return m.settings_api_provider_dialog_api_key_placeholder();
	}

	get hasSavedApiKey(): boolean {
		return this.#savedKeyConfigured;
	}

	get canRemoveSavedKey(): boolean {
		return this.#savedKeyConfigured && !this.apiKeyRequired;
	}

	get keyRemovalSelected(): boolean {
		return this.canRemoveSavedKey && this.#keyRemovalRequested;
	}

	get apiKeyEntryRequired(): boolean {
		return (this.apiKeyRequired && !this.apiProviderId) || this.#originNeedsNewKey;
	}

	get originChanged(): boolean {
		return Boolean(this.apiProviderId && this.#savedBaseUrl) &&
			!sameOrigin(this.#savedBaseUrl, this.baseUrl.trim());
	}

	get #originNeedsNewKey(): boolean {
		return this.originChanged && this.#savedKeyConfigured && !this.keyRemovalSelected;
	}

	get canRemoveHeaders(): boolean {
		return Boolean(this.apiProviderId) && this.configuredHeaderNames.length > 0 && !this.originChanged;
	}

	get headerRemovalSelected(): boolean {
		return this.canRemoveHeaders && this.#headerRemovalRequested;
	}

	get #clearsPrivateHeaders(): boolean {
		return this.configuredHeaderNames.length > 0 && (this.originChanged || this.#headerRemovalRequested);
	}

	get originChangeNotices(): string[] {
		if (!this.originChanged) return [];
		const notices: string[] = [];
		if (this.#savedKeyConfigured) {
			notices.push(this.canRemoveSavedKey
				? m.settings_api_provider_dialog_origin_changed_key_or_removal()
				: m.settings_api_provider_dialog_origin_changed_key());
		}
		if (this.#clearsPrivateHeaders) notices.push(m.settings_api_provider_dialog_origin_changed_headers());
		return notices;
	}

	get apiKeyStatus(): ApiKeyStatus {
		if (this.apiKey.trim()) return 'replacement';
		if (this.keyRemovalSelected) return 'removal';
		return this.#savedKeyConfigured ? 'configured' : 'not-configured';
	}

	get apiKeyStatusText(): string | null {
		if (!this.apiProviderId) return null;
		switch (this.apiKeyStatus) {
			case 'replacement':
				return this.#savedKeyConfigured
					? m.settings_api_provider_dialog_api_key_status_replacing()
					: m.settings_api_provider_dialog_api_key_status_adding();
			case 'removal':
				return m.settings_api_provider_dialog_api_key_status_removing();
			case 'configured':
				return m.settings_api_provider_dialog_api_key_status_saved();
			case 'not-configured':
				return m.settings_api_provider_dialog_api_key_status_none();
		}
	}

	get apiKeyRequired(): boolean {
		return this.#duplicateRequiresApiKey ||
			(!this.apiProviderId && this.options.getInitialKeyDraft?.()?.template.apiKeyRequired === true) ||
			apiProviderTemplate(this.protocol, this.templateId)?.apiKeyRequired === true;
	}

	get title(): string {
		return this.protocol === 'anthropic-messages'
			? m.settings_api_provider_dialog_title_anthropic()
			: m.settings_api_provider_dialog_title_openai();
	}

	get description(): string {
		return this.protocol === 'anthropic-messages'
			? m.settings_api_provider_dialog_description_anthropic()
			: m.settings_api_provider_dialog_description_openai();
	}

	get baseUrlPlaceholder(): string {
		return this.protocol === 'anthropic-messages'
			? m.settings_api_provider_dialog_base_url_placeholder_anthropic()
			: m.settings_api_provider_dialog_base_url_placeholder_openai();
	}

	get usesOpenAiCapabilityToggles(): boolean {
		return this.protocol === 'openai-compatible';
	}

	get supportsChatCompletionsApi(): boolean {
		return this.protocol === 'openai-compatible' && this.openAiCapabilities.chatCompletions;
	}

	get supportsResponsesApi(): boolean {
		return this.protocol === 'openai-compatible' && this.openAiCapabilities.responses;
	}

	private get hasRequiredApiCapability(): boolean {
		if (this.protocol !== 'openai-compatible') return true;
		return this.openAiCapabilities.chatCompletions || this.openAiCapabilities.responses;
	}

	get modelOptions(): ModelOption[] {
		return parseModelsText(this.modelsText);
	}

	get hasModels(): boolean {
		return this.modelOptions.length > 0;
	}

	get defaultModelIsValid(): boolean {
		const selected = this.defaultModel.trim();
		return Boolean(selected) && this.modelOptions.some((model) => model.value === selected);
	}

	get defaultModelLabel(): string {
		return (
			this.modelOptions.find((model) => model.value === this.defaultModel)?.label ??
			m.settings_api_provider_dialog_default_model_placeholder()
		);
	}

	get canFetchModels(): boolean {
		return Boolean(
			this.canProbe &&
			this.baseUrl.trim() &&
			this.#hasRequiredCredential &&
			!this.#saveUnconfirmed &&
			!this.isInitializing &&
			!this.isFetchingModels,
		);
	}

	get canTest(): boolean {
		return this.canProbe && this.canSave && !this.isTesting;
	}

	get #hasRequiredCredential(): boolean {
		return !this.apiKeyEntryRequired || Boolean(this.apiKey.trim());
	}

	get #probesExplicitCredential(): boolean {
		return this.#credentialEdit() !== undefined;
	}

	get canProbe(): boolean {
		if (!this.options.isExecutorReady() || this.profileOutdated || this.#endpointMissing) return false;
		if (!this.apiProviderId || this.#probesExplicitCredential) return true;
		if (this.headerRemovalSelected) return false;
		return this.options.providers.isAssigned(this.options.modelCatalog.executorId, this.apiProviderId);
	}

	get canSave(): boolean {
		return Boolean(
			this.label.trim() &&
			this.baseUrl.trim() &&
			this.hasModels &&
			this.defaultModelIsValid &&
			this.hasRequiredApiCapability &&
			this.#hasRequiredCredential &&
			!this.isSaving &&
			!this.isInitializing &&
			!this.#saveUnconfirmed &&
			!this.profileOutdated &&
			!this.#endpointMissing &&
			!this.options.providers.changesPaused &&
			!this.isFetchingModels,
		);
	}

	async load(): Promise<void> {
		this.dispose();
		if (this.options.providers.changesPaused) {
			const version = this.#loadVersion;
			this.isInitializing = true;
			await this.options.providers.settle();
			if (this.#loadVersion !== version) return;
			this.isInitializing = false;
			if (this.options.providers.changesPaused) {
				this.#saveUnconfirmed = true;
				this.error = SAVE_UNCONFIRMED_ERROR;
			}
		}
		const endpointId = this.endpointId;
		if (!endpointId) {
			this.beginCreate();
			return;
		}

		const found = this.options.providers.findEndpoint(endpointId);
		if (!found) {
			this.#endpointMissing = true;
			this.error = m.settings_api_provider_dialog_endpoint_missing();
			return;
		}

		this.proxy = found.apiProvider.proxy;
		this.label = found.apiProvider.label;
		this.baseUrl = found.endpoint.baseUrl;
		this.defaultModel = found.endpoint.defaultModel;
		this.supportsImages = found.endpoint.supportsImages;
		this.modelDiscovery = found.endpoint.modelDiscovery ?? 'none';
		this.templateId = found.apiProvider.templateId ?? 'custom';
		this.modelsText = found.endpoint.models.map((model) => formatModelLine(model)).join('\n');
		this.openAiCapabilities = this.openAiCapabilitiesFrom(found.endpoint.capabilities);
		if (this.options.getDuplicate?.()) {
			this.#duplicateRequiresApiKey = found.endpoint.hasApiKey;
			this.label += ' copy';
			this.#resetProfileIdentity();
			return;
		}

		this.apiProviderId = found.apiProvider.id;
		this.#savedEndpointId = found.endpoint.id;
		this.#profileListed = true;
		this.revision = found.apiProvider.revision;
		this.#savedKeyConfigured = found.endpoint.hasApiKey;
		this.configuredHeaderNames = found.endpoint.configuredHeaderNames;
		this.#savedExecutorIds = this.options.providers.executorIdsFor(found.apiProvider.id);
		this.executorIds = [...this.#savedExecutorIds];
		this.#rememberProfile();
	}

	dispose(): void {
		this.#loadVersion++;
		this.#endpointMissing = false;
		this.isInitializing = false;
		this.#saveUnconfirmed = false;
		this.clearProbeResults();
		this.isSaving = false;
		this.#clearCredentialDraft();
		this.#savedKeyConfigured = false;
		this.configuredHeaderNames = [];
		this.#duplicateRequiresApiKey = false;
	}

	discardCredentials(): void {
		if (this.isSaving) this.#abandonProbes();
		else this.clearProbeResults();
		this.#apiKey = '';
		this.options.getInitialKeyDraft?.()?.takeApiKey();
	}

	selectKeyRemoval(): void {
		if (!this.canRemoveSavedKey || this.isSaving) return;
		this.clearProbeResults();
		this.#apiKey = '';
		this.#keyRemovalRequested = true;
	}

	undoKeyRemoval(): void {
		if (this.isSaving || !this.#keyRemovalRequested) return;
		this.clearProbeResults();
		this.#keyRemovalRequested = false;
	}

	selectHeaderRemoval(): void {
		if (!this.canRemoveHeaders || this.isSaving) return;
		this.clearProbeResults();
		this.#headerRemovalRequested = true;
	}

	undoHeaderRemoval(): void {
		if (this.isSaving || !this.#headerRemovalRequested) return;
		this.clearProbeResults();
		this.#headerRemovalRequested = false;
	}

	#clearCredentialDraft(): void {
		this.#apiKey = '';
		this.#keyRemovalRequested = false;
		this.#headerRemovalRequested = false;
	}

	#credentialEdit(): CredentialEdit | undefined {
		const value = this.apiKey.trim();
		if (value) return { action: 'replace', value };
		return this.keyRemovalSelected ? { action: 'clear' } : undefined;
	}

	applyProxy(proxy: ProviderProxyPolicy) {
		this.clearProbeResults();
		this.proxy = proxy;
	}

	clearProbeResults(): void {
		this.#contextVersion++;
		this.#abandonProbes();
		this.error = this.#saveUnconfirmed ? SAVE_UNCONFIRMED_ERROR : null;
	}

	#abandonProbes(): void {
		this.#probeVersion++;
		this.isTesting = false;
		this.isFetchingModels = false;
		this.testMessage = null;
	}

	#isCurrent(catalog: DialogOptions['modelCatalog'], version: number): boolean {
		return this.options.modelCatalog === catalog && this.#contextVersion === version;
	}

	#isCurrentProbe(catalog: DialogOptions['modelCatalog'], probe: number): boolean {
		return this.options.modelCatalog === catalog && this.#probeVersion === probe;
	}

	#isCurrentDraft(catalog: DialogOptions['modelCatalog'], probe: number, draft: string): boolean {
		return this.#isCurrentProbe(catalog, probe) &&
			!this.#saveUnconfirmed &&
			draft === JSON.stringify(this.payload());
	}

	#probedProfileIsCurrent(catalog: DialogOptions['modelCatalog']): boolean {
		if (!this.apiProviderId || !this.#savedEndpointId) return true;
		if (this.#probesExplicitCredential) return !this.profileOutdated;
		const providers = this.options.providers;
		const found = providers.findEndpoint(this.#savedEndpointId);
		return found?.apiProvider.id === this.apiProviderId &&
			found.apiProvider.revision === this.revision &&
			providers.isAssigned(catalog.executorId, this.apiProviderId);
	}

	#publishesProbe(catalog: DialogOptions['modelCatalog'], probe: number, draft: string): boolean {
		if (!this.#isCurrentDraft(catalog, probe, draft)) return false;
		if (this.#probedProfileIsCurrent(catalog)) return true;
		this.error = PROFILE_CHANGED_ERROR;
		return false;
	}

	#resetProfileIdentity(): void {
		this.apiProviderId = null;
		this.#savedEndpointId = null;
		this.#profileListed = false;
		this.#unlistedSnapshot = null;
		this.revision = undefined;
		this.executorIds = [this.options.modelCatalog.executorId];
		this.#savedExecutorIds = [];
		this.#savedLabel = '';
		this.#savedEndpoint = '';
		this.#savedModels = '';
		this.#savedBaseUrl = '';
		this.#savedProxy = this.proxy;
		this.#savedKeyConfigured = false;
		this.configuredHeaderNames = [];
	}

	beginCreate(): void {
		this.proxy = { mode: 'inherit' };
		this.#duplicateRequiresApiKey = false;
		const initialKeyDraft = this.options.getInitialKeyDraft?.();
		const template =
			initialKeyDraft?.template ??
			apiProviderTemplate(this.protocol, this.options.getTemplateId?.() ?? 'custom') ??
			apiProviderTemplate(this.protocol, 'custom');
		if (!template) {
			this.error = m.settings_api_provider_dialog_no_template({
				protocol: localizedProtocolLabel(this.protocol),
			});
			return;
		}
		this.#resetProfileIdentity();
		this.templateId = template.id;
		this.label = template.label;
		this.baseUrl = template.baseUrl;
		const draftKey = initialKeyDraft?.takeApiKey() ?? '';
		this.#apiKey = this.#saveUnconfirmed ? '' : draftKey;
		this.defaultModel = template.defaultModel;
		this.modelsText = template.models.map((model) => formatModelLine(model)).join('\n');
		this.supportsImages = template.supportsImages;
		this.modelDiscovery = template.modelDiscovery;
		this.openAiCapabilities = this.openAiCapabilitiesFrom(template.capabilities);
	}

	syncDefaultModelWithModels(): void {
		if (this.defaultModelIsValid) return;
		this.defaultModel = this.modelOptions[0]?.value ?? '';
	}

	setExecutorSelected(executorId: string, selected: boolean): void {
		if (this.isSaving) return;
		this.executorIds = selected
			? [...new Set([...this.executorIds, executorId])]
			: this.executorIds.filter((id) => id !== executorId);
	}

	setSupportsChatCompletionsApi(enabled: boolean): void {
		this.openAiCapabilities = {
			...this.openAiCapabilities,
			chatCompletions: enabled,
		};
	}

	setSupportsResponsesApi(enabled: boolean): void {
		this.openAiCapabilities = {
			...this.openAiCapabilities,
			responses: enabled,
		};
	}

	private openAiCapabilitiesFrom(
		value: OpenAiEndpointCapabilities | undefined,
	): OpenAiEndpointCapabilities {
		if (this.protocol !== 'openai-compatible') {
			return { chatCompletions: false, responses: false };
		}
		return {
			chatCompletions: value?.chatCompletions ?? true,
			responses: value?.responses ?? false,
		};
	}

	payload(): ApiProviderInput {
		const apiKey = this.#credentialEdit();
		return {
			proxy: this.proxy,
			revision: this.revision,
			apiProviderId: this.apiProviderId ?? undefined,
			endpointId: this.#savedEndpointId ?? undefined,
			templateId: this.templateId,
			label: this.label.trim(),
			endpoint: {
				id: this.#savedEndpointId ?? undefined,
				protocol: this.protocol,
				baseUrl: this.baseUrl.trim(),
				...(apiKey ? { apiKey } : {}),
				...(this.protocol === 'openai-compatible' ? { capabilities: this.openAiCapabilities } : {}),
				defaultModel: this.defaultModel.trim(),
				models: this.modelOptions,
				supportsImages: this.supportsImages,
				modelDiscovery: this.modelDiscovery,
			},
		};
	}

	#rememberProfile(): void {
		const payload = this.payload();
		this.#savedLabel = payload.label;
		this.#savedEndpoint = endpointFields(payload.endpoint);
		this.#savedModels = JSON.stringify(payload.endpoint.models);
		this.#savedBaseUrl = payload.endpoint.baseUrl;
		this.#savedProxy = this.proxy;
	}

	#updatePatch(payload: ApiProviderInput, executorIds: string[]): ApiProviderUpdatePatch {
		const patch: ApiProviderUpdatePatch = this.#narrowUpdatePatch(payload) ?? {
			...payload,
			endpoint: this.#endpointPatch(payload.endpoint),
		};
		if (!sameProxy(this.proxy, this.#savedProxy)) patch.proxy = this.proxy;
		const publishesKey = payload.endpoint.apiKey?.action === 'replace';
		if (publishesKey || !sameExecutorIds(executorIds, this.#savedExecutorIds)) {
			patch.executorIds = executorIds;
			patch.expectedExecutorIds = [...this.#savedExecutorIds];
		}
		return patch;
	}

	#endpointPatch({ models, ...fields }: ApiProviderEndpointInput): ApiProviderEndpointPatch {
		const patch: ApiProviderEndpointPatch = { ...fields };
		if (models && JSON.stringify(models) !== this.#savedModels) patch.models = models;
		if (this.#clearsPrivateHeaders) patch.privateHeaders = { action: 'clear' };
		return patch;
	}

	#narrowUpdatePatch(payload: ApiProviderInput): ApiProviderUpdatePatch | null {
		if (endpointFields(payload.endpoint) !== this.#savedEndpoint) return null;
		const { id, apiKey } = payload.endpoint;
		const editsCredentials = Boolean(apiKey) || this.#clearsPrivateHeaders;
		if (editsCredentials && !id) return null;
		const endpoint: ApiProviderEndpointCredentialPatch | null = id && editsCredentials ? {
			id,
			...(apiKey ? { apiKey } : {}),
			...(this.#clearsPrivateHeaders ? { privateHeaders: { action: 'clear' } } : {}),
		} : null;
		return {
			revision: this.revision,
			...(payload.label !== this.#savedLabel ? { label: payload.label } : {}),
			...(endpoint ? { endpoint } : {}),
		};
	}

	#executorBaselineIsCurrent(providerId: string): boolean {
		return sameExecutorIds(this.#savedExecutorIds, this.options.providers.executorIdsFor(providerId));
	}

	async save(): Promise<void> {
		if (!this.canSave) return;
		if (this.apiProviderId && !this.#executorBaselineIsCurrent(this.apiProviderId)) {
			this.error = 'Executor access changed while this profile was open. Reopen it before saving.';
			return;
		}
		const catalog = this.options.modelCatalog;
		const version = this.#contextVersion;
		const submittedEndpointId = this.#savedEndpointId;
		this.isSaving = true;
		this.error = null;
		let receivedSave = false;
		try {
			const payload = this.payload();
			const executorIds = [...this.executorIds];
			const providerId = this.apiProviderId;
			const update = providerId ? this.#updatePatch(payload, executorIds) : null;
			const saved = await this.options.providers.trackSave<ApiProviderUpdateResult>(() => providerId && update
				? updateApiProvider(providerId, update)
				: createApiProvider({ ...payload, executorIds }));
			const reportsAssignment = !update || update.executorIds !== undefined;
			const savedEndpoint = reportsAssignment && !hasAssignmentOutcome(saved)
				? null
				: confirmedEndpoint(saved, submittedEndpointId);
			receivedSave = true;
			if (this.#contextVersion === version) {
				this.#clearCredentialDraft();
				if (savedEndpoint) {
					this.#adoptSavedProfile(saved, savedEndpoint);
					if (saved.assignment?.status === 'assigned') {
						this.#savedExecutorIds = executorIds;
					} else if (payload.endpoint.apiKey?.action === 'replace') {
						this.#savedExecutorIds = this.#savedExecutorIds.filter((id) => executorIds.includes(id));
					}
				} else {
					this.#saveUnconfirmed = true;
				}
			}
			if (savedEndpoint && saved.assignment?.status !== 'unknown') this.options.providers.invalidate();
			else this.options.providers.reportUnknownOutcome();
			await this.options.providers.refresh();
			if (!savedEndpoint) throw new Error(SAVE_UNCONFIRMED_ERROR);
			if (saved.assignment && saved.assignment.status !== 'assigned') {
				throw new Error(saved.assignment.error);
			}
			if (this.#isCurrent(catalog, version) && this.options.isExecutorReady()) await catalog.forceRefresh();
			if (this.#contextVersion !== version) return;
			this.options.onSaved?.();
		} catch (err) {
			const outcomeUnknown = !receivedSave && !isControllerRefusal(err, ['API_PROVIDER_STORAGE_UNAVAILABLE']);
			this.#reportSaveFailure(err, outcomeUnknown, version);
		} finally {
			if (this.#contextVersion === version) this.isSaving = false;
		}
	}

	#adoptSavedProfile(
		saved: ApiProviderUpdateResult,
		endpoint: ApiProviderUpdateResult['endpoints'][number],
	): void {
		this.apiProviderId = saved.id;
		this.#savedEndpointId = endpoint.id;
		this.#unlistedSnapshot = this.options.providers.snapshot;
		this.revision = saved.revision;
		this.#savedKeyConfigured = endpoint.hasApiKey;
		this.configuredHeaderNames = endpoint.configuredHeaderNames;
		this.#rememberProfile();
		this.#saveUnconfirmed = saved.assignment?.status === 'unknown';
	}

	#reportSaveFailure(error: unknown, outcomeUnknown: boolean, version: number): void {
		if (outcomeUnknown) this.options.providers.reportUnknownOutcome();
		else this.options.providers.invalidate();
		if (this.#contextVersion !== version) return;
		this.error = error instanceof Error ? error.message : String(error);
		if (!outcomeUnknown) return;
		this.#saveUnconfirmed = true;
		this.discardCredentials();
		this.error = SAVE_UNCONFIRMED_ERROR;
	}

	async fetchModels(): Promise<void> {
		if (!this.canFetchModels) return;
		const catalog = this.options.modelCatalog;
		const probe = this.#probeVersion;
		const draft = JSON.stringify(this.payload());
		const explicitCredential = this.#probesExplicitCredential;
		const draftKey = this.apiKey.trim();
		this.isFetchingModels = true;
		this.error = null;
		this.testMessage = null;
		try {
			const discoveryKind =
				this.modelDiscovery === 'none'
					? discoveryKindForProtocol(this.protocol)
					: this.modelDiscovery;
			const result = await discoverApiProviderModels({
				proxy: this.proxy,
				protocol: this.protocol,
				baseUrl: this.baseUrl.trim(),
				...(draftKey ? { apiKey: draftKey } : {}),
				...(!explicitCredential && {
					apiProviderId: this.apiProviderId,
					endpointId: this.#savedEndpointId,
					revision: this.revision,
				}),
				modelDiscovery: discoveryKind,
			}, catalog.executorId);
			if (!this.#publishesProbe(catalog, probe, draft)) return;
			if (!result.success) {
				this.error = result.error || m.settings_api_provider_dialog_fetch_failed();
				return;
			}
			if (!result.models?.length) {
				this.error = m.settings_api_provider_dialog_no_models_returned();
				return;
			}
			const sortedModels = sortModelsForDisplay(result.models);
			this.modelsText = sortedModels.map((model) => formatModelLine(model)).join('\n');
			this.modelDiscovery = discoveryKind;
			this.defaultModel = chooseDefaultModel(sortedModels, this.defaultModel);
			this.testMessage = m.settings_api_provider_dialog_models_fetched({
				count: result.models.length,
			});
		} catch (err) {
			if (this.#publishesProbe(catalog, probe, draft)) this.error = err instanceof Error ? err.message : String(err);
		} finally {
			if (this.#isCurrentProbe(catalog, probe)) this.isFetchingModels = false;
		}
	}

	async test(): Promise<void> {
		if (!this.canTest) return;
		const catalog = this.options.modelCatalog;
		const probe = this.#probeVersion;
		const input = this.payload();
		const draft = JSON.stringify(input);
		this.isTesting = true;
		this.error = null;
		this.testMessage = null;
		try {
			if (this.#probesExplicitCredential) {
				delete input.apiProviderId;
				delete input.endpointId;
				delete input.revision;
				delete input.endpoint.id;
			} else if (this.#savedKeyConfigured) input.endpoint.apiKey = { action: 'keep' };
			const result = await testApiProvider(input, catalog.executorId);
			if (!this.#publishesProbe(catalog, probe, draft)) return;
			if (!result.success) {
				this.error = result.error || m.settings_api_provider_dialog_test_failed();
				return;
			}
			this.testMessage = m.settings_api_provider_dialog_endpoint_accepted({
				protocol: localizedProtocolLabel(this.protocol),
			});
			if (result.models?.length && !this.modelsText.trim()) {
				this.modelsText = result.models.map((model) => formatModelLine(model)).join('\n');
				this.syncDefaultModelWithModels();
			}
		} catch (err) {
			if (this.#publishesProbe(catalog, probe, draft)) this.error = err instanceof Error ? err.message : String(err);
		} finally {
			if (this.#isCurrentProbe(catalog, probe)) this.isTesting = false;
		}
	}
}

function hasAssignmentOutcome(saved: Partial<ApiProviderUpdateResult> | null): boolean {
	const status = saved?.assignment?.status;
	return status === 'assigned' || status === 'not-assigned' || status === 'unknown';
}

function confirmedEndpoint(
	saved: Partial<ApiProviderUpdateResult> | null,
	submittedEndpointId: string | null,
): ApiProviderEndpointCatalogEntry | null {
	if (!saved?.id || typeof saved.revision !== 'number' || !Array.isArray(saved.endpoints)) return null;
	const endpoint = submittedEndpointId
		? saved.endpoints.find((candidate) => candidate?.id === submittedEndpointId)
		: saved.endpoints.length === 1 ? saved.endpoints[0] : undefined;
	const valid = Boolean(endpoint?.id) && typeof endpoint?.hasApiKey === 'boolean' &&
		Array.isArray(endpoint.configuredHeaderNames);
	return valid && endpoint ? endpoint : null;
}

function endpointFields(endpoint: ApiProviderEndpointInput): string {
	const { apiKey: _credential, ...fields } = endpoint;
	return JSON.stringify(fields);
}

function sameProxy(left: ProviderProxyPolicy, right: ProviderProxyPolicy): boolean {
	if (left.mode !== 'custom' || right.mode !== 'custom') return left.mode === right.mode;
	return left.httpProxy === right.httpProxy && left.httpsProxy === right.httpsProxy && left.noProxy === right.noProxy;
}

function endpointOrigin(baseUrl: string): string | null {
	const text = /^https?:\/\//u.test(baseUrl) ? baseUrl : `https://${baseUrl}`;
	try {
		return new URL(text).origin;
	} catch {
		return null;
	}
}

function sameOrigin(saved: string, edited: string): boolean {
	const origin = endpointOrigin(edited);
	return origin !== null && origin === endpointOrigin(saved);
}

function sameExecutorIds(left: string[], right: string[]): boolean {
	return left.length === right.length && left.every((id) => right.includes(id));
}

function parseModelsText(text: string): ModelOption[] {
	if (!text.trim()) {
		return [];
	}
	return text
		.split('\n')
		.map((line) => line.trim())
		.filter(Boolean)
		.map((line) => {
			const pipe = line.indexOf('|');
			if (pipe >= 0) {
				return { value: line.slice(0, pipe).trim(), label: line.slice(pipe + 1).trim() };
			}
			return { value: line, label: line };
		})
		.filter((model) => Boolean(model.value && model.label));
}

function formatModelLine(model: ModelOption): string {
	return model.value === model.label ? model.value : `${model.value}|${model.label}`;
}

function sortModelsForDisplay(models: ModelOption[]): ModelOption[] {
	return [...models].sort((left, right) =>
		formatModelLine(left).localeCompare(formatModelLine(right), undefined, {
			numeric: true,
			sensitivity: 'base',
		}),
	);
}

function chooseDefaultModel(models: ModelOption[], current: string): string {
	const selected = current.trim();
	if (selected && models.some((model) => model.value === selected)) return selected;
	return models[0]?.value ?? '';
}

function discoveryKindForProtocol(protocol: ApiProtocol): ModelDiscoveryKind {
	return protocol === 'anthropic-messages' ? 'anthropic-models' : 'openai-models';
}

function localizedProtocolLabel(protocol: ApiProtocol): string {
	return protocol === 'anthropic-messages'
		? m.settings_api_provider_dialog_protocol_anthropic()
		: m.settings_api_provider_dialog_protocol_openai();
}
