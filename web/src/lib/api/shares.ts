import { apiPost, apiDelete, parseApiResponse, publicApiFetch } from './client.js';
import type {
	ShareChatResponse,
	GetSharedChatResponse,
	RevokeShareResponse,
} from '$shared/share-types';

export async function shareChat(chatId: string): Promise<ShareChatResponse> {
	return apiPost<ShareChatResponse>('/api/v1/chats/share', { chatId });
}

export async function revokeShare(chatId: string): Promise<RevokeShareResponse> {
	return apiDelete<RevokeShareResponse>(`/api/v1/chats/share?chatId=${encodeURIComponent(chatId)}`);
}

export async function getSharedChat(
	token: string,
	before?: number,
	version?: string | null,
): Promise<GetSharedChatResponse> {
	const params = new URLSearchParams({ token, limit: '200' });
	if (before !== undefined) params.set('before', String(before));
	if (version) params.set('version', version);
	const response = await publicApiFetch(`/api/v1/shared?${params.toString()}`);
	return parseApiResponse<GetSharedChatResponse>(response);
}
