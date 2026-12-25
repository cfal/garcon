import type { ChatImage } from '$shared/chat-types';
import type { OptimisticUserInput } from '$lib/chat/transcript/optimistic-user-input.js';
import {
	MAX_CHAT_ATTACHMENT_COUNT,
	MAX_CHAT_ATTACHMENT_FILE_BYTES,
	MAX_CHAT_ATTACHMENT_TOTAL_BYTES,
	MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES,
	isVideoAttachmentMimeType,
} from '$shared/attachments';
import { mimeTypeForChatAttachment } from '$lib/chat/composer/image-attachment.svelte.js';
import * as m from '$lib/paraglide/messages.js';

export function errorDetail(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

export async function prepareChatImages(files: readonly File[]): Promise<ChatImage[]> {
	assertAttachmentLimits(files);
	const attachments: ChatImage[] = [];
	for (const file of files) attachments.push(await fileToChatImage(file));
	return attachments;
}

function assertAttachmentLimits(files: readonly File[]): void {
	if (files.length > MAX_CHAT_ATTACHMENT_COUNT) {
		throw new Error(m.chat_attachment_count_limit({ count: MAX_CHAT_ATTACHMENT_COUNT }));
	}
	const totalBytes = files.reduce((sum, file) => sum + file.size, 0);
	if (totalBytes > MAX_CHAT_ATTACHMENT_TOTAL_BYTES) {
		throw new Error(m.chat_attachment_total_size_limit());
	}
	for (const file of files) {
		const mimeType = mimeTypeForChatAttachment(file);
		const maxBytes = isVideoAttachmentMimeType(mimeType)
			? MAX_CHAT_VIDEO_ATTACHMENT_FILE_BYTES
			: MAX_CHAT_ATTACHMENT_FILE_BYTES;
		if (file.size > maxBytes) {
			throw new Error(m.chat_attachment_file_size_limit({ sizeMb: maxBytes / (1024 * 1024) }));
		}
	}
}

export function optimisticUserInput(
	chatId: string,
	content: string,
	images: ChatImage[],
	clientMessageId: string,
	contentMode?: 'literal',
	contentFormat?: 'plain' | 'markdown',
): OptimisticUserInput {
	return {
		chatId,
		clientMessageId,
		content,
		...(contentMode ? { contentMode } : {}),
		...(contentFormat ? { contentFormat } : {}),
		createdAt: new Date().toISOString(),
		delivery: 'pending',
		...(images.length > 0 ? { images } : {}),
	};
}

async function fileToChatImage(file: File): Promise<ChatImage> {
	const data = await new Promise<string>((resolve, reject) => {
		const reader = new FileReader();
		reader.onload = () => {
			if (typeof reader.result === 'string') {
				resolve(reader.result);
			} else {
				reject(new Error('Failed to read attachment data URL'));
			}
		};
		reader.onerror = () => reject(reader.error ?? new Error('Failed to read attachment'));
		reader.onabort = () => reject(new Error('Attachment read aborted'));
		reader.readAsDataURL(file);
	});
	return { data, name: file.name, mimeType: mimeTypeForChatAttachment(file) };
}
