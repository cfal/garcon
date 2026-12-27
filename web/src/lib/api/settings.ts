import { apiGet, apiPut, apiPost, apiDelete } from './client.js';
import {
	type RemoteSettingsSnapshot,
	type UpdateRemoteSettingsInput,
	normalizeRemoteSettingsSnapshot,
} from '$shared/settings';
import type {
	GenerationModelTestResponse,
	GenerationTestTarget,
} from '$shared/generation-test-contracts';
import type {
	UpdateChatTitleRequest,
	UpdateChatTitleResponse,
} from '$shared/chat-title-contracts';

const GENERATION_MODEL_TEST_TIMEOUT_MS = 120_000;

export async function updateSessionName(
	chatId: string,
	title: string,
): Promise<UpdateChatTitleResponse> {
	const request: UpdateChatTitleRequest = { chatId, title };
	return apiPut<UpdateChatTitleResponse>('/api/v1/app/session-name', request);
}

export async function getRemoteSettings(
	options: { telegramSettled?: boolean } = {},
): Promise<RemoteSettingsSnapshot> {
	const query = options.telegramSettled ? '?telegramSettled=true' : '';
	const payload = await apiGet<unknown>(`/api/v1/app/settings${query}`);
	const snapshot = normalizeRemoteSettingsSnapshot(payload);
	if (!snapshot) {
		throw new Error('Invalid remote settings response');
	}
	return snapshot;
}

export interface UpdateRemoteSettingsResponse {
	success: boolean;
	settings: RemoteSettingsSnapshot;
}

export async function updateRemoteSettings(
	patch: UpdateRemoteSettingsInput,
): Promise<UpdateRemoteSettingsResponse> {
	const payload = await apiPut<UpdateRemoteSettingsResponse>('/api/v1/app/settings', patch);
	const snapshot = normalizeRemoteSettingsSnapshot(payload.settings);
	if (!snapshot) {
		throw new Error('Invalid remote settings update response');
	}
	return { ...payload, settings: snapshot };
}

export async function testGenerationModel(
	target: GenerationTestTarget,
	configurationKey: string,
): Promise<GenerationModelTestResponse> {
	return apiPost<GenerationModelTestResponse>(
		'/api/v1/app/generation/test',
		{ target, configurationKey },
		{ timeoutMs: GENERATION_MODEL_TEST_TIMEOUT_MS },
	);
}

export interface TelegramTestResponse {
	success: boolean;
	error?: string;
}

export interface TelegramBotIdentity {
	id: number;
	username: string;
	firstName: string;
}

export interface TelegramSettingsMutationResponse {
	success: boolean;
	telegramRevision: number;
	settings: RemoteSettingsSnapshot;
	error?: string;
}

export interface TelegramTokenTestResponse {
	success: boolean;
	bot: TelegramBotIdentity;
	error?: string;
}

export interface TelegramRecipientLinkResponse {
	success: boolean;
	linkUrl: string;
	linkId: string;
	telegramRevision: number;
	settings: RemoteSettingsSnapshot;
	error?: string;
}

function normalizeTelegramSettingsMutationResponse(
	payload: TelegramSettingsMutationResponse,
): TelegramSettingsMutationResponse {
	const snapshot = normalizeRemoteSettingsSnapshot(payload.settings);
	if (!snapshot || !Number.isSafeInteger(payload.telegramRevision)) {
		throw new Error('Invalid Telegram settings response');
	}
	return { ...payload, settings: snapshot };
}

export async function sendTelegramTest(expectedRevision: number): Promise<TelegramTestResponse> {
	return apiPost<TelegramTestResponse>(`/api/v1/app/telegram/test?expectedRevision=${expectedRevision}`);
}

export async function saveTelegramBotToken(
	botToken: string,
	expectedRevision: number,
): Promise<TelegramSettingsMutationResponse> {
	const payload = await apiPut<TelegramSettingsMutationResponse>('/api/v1/app/telegram/token', {
		botToken,
		expectedRevision,
	});
	return normalizeTelegramSettingsMutationResponse(payload);
}

export async function testTelegramBotToken(expectedRevision: number): Promise<TelegramTokenTestResponse> {
	return apiPost<TelegramTokenTestResponse>('/api/v1/app/telegram/token/test', {
		expectedRevision,
	});
}

export async function clearTelegramBotToken(
	expectedRevision: number,
): Promise<TelegramSettingsMutationResponse> {
	const payload = await apiDelete<TelegramSettingsMutationResponse>(
		`/api/v1/app/telegram/token?expectedRevision=${expectedRevision}`,
	);
	return normalizeTelegramSettingsMutationResponse(payload);
}

export async function beginTelegramRecipientLink(
	expectedRevision: number,
): Promise<TelegramRecipientLinkResponse> {
	const payload = await apiPost<TelegramRecipientLinkResponse>(
		`/api/v1/app/telegram/recipient/link?expectedRevision=${expectedRevision}`,
	);
	const snapshot = normalizeRemoteSettingsSnapshot(payload.settings);
	if (
		!snapshot ||
		!Number.isSafeInteger(payload.telegramRevision) ||
		typeof payload.linkUrl !== 'string' ||
		typeof payload.linkId !== 'string'
	) {
		throw new Error('Invalid Telegram recipient link response');
	}
	return { ...payload, settings: snapshot };
}

export async function resolveTelegramRecipientLink(
	linkId: string | undefined,
): Promise<TelegramSettingsMutationResponse> {
	const query = linkId === undefined ? '' : `?linkId=${encodeURIComponent(linkId)}`;
	const payload = await apiPost<TelegramSettingsMutationResponse>(
		`/api/v1/app/telegram/recipient/resolve${query}`,
		undefined,
		{ timeoutMs: 25_000 },
	);
	return normalizeTelegramSettingsMutationResponse(payload);
}

export async function clearTelegramRecipient(
	expectedRevision: number,
): Promise<TelegramSettingsMutationResponse> {
	const payload = await apiDelete<TelegramSettingsMutationResponse>(
		`/api/v1/app/telegram/recipient?expectedRevision=${expectedRevision}`,
	);
	return normalizeTelegramSettingsMutationResponse(payload);
}

export interface SavedChatSearch {
	id: string;
	title: string | null;
	query: string;
	showAsSidebarPill: boolean;
	showInSidebarMenu: boolean;
	showInSearchDialog: boolean;
	createdAt: string;
	updatedAt: string;
}

export async function getSavedSearches(): Promise<{ savedSearches: SavedChatSearch[] }> {
	return apiGet('/api/v1/app/saved-searches');
}

export async function createSavedSearch(
	input: Pick<
		SavedChatSearch,
		'title' | 'query' | 'showAsSidebarPill' | 'showInSidebarMenu' | 'showInSearchDialog'
	>,
): Promise<{ success: boolean; savedSearch: SavedChatSearch }> {
	return apiPost('/api/v1/app/saved-searches', input);
}

export async function updateSavedSearch(
	id: string,
	patch: Partial<
		Pick<
			SavedChatSearch,
			'title' | 'query' | 'showAsSidebarPill' | 'showInSidebarMenu' | 'showInSearchDialog'
		>
	>,
): Promise<{ success: boolean; savedSearch: SavedChatSearch }> {
	return apiPut('/api/v1/app/saved-searches', { id, ...patch });
}

export async function deleteSavedSearch(id: string): Promise<{ success: boolean }> {
	return apiDelete(`/api/v1/app/saved-searches?id=${encodeURIComponent(id)}`);
}

export async function reorderSavedSearches(
	oldOrder: string[],
	newOrder: string[],
): Promise<{ success: boolean }> {
	return apiPut('/api/v1/app/saved-searches/reorder', { oldOrder, newOrder });
}
