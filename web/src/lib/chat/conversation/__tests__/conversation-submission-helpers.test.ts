import { afterEach, describe, expect, it, vi } from 'vitest';

import {
	MAX_CHAT_ATTACHMENT_COUNT,
	MAX_CHAT_ATTACHMENT_FILE_BYTES,
	MAX_CHAT_ATTACHMENT_TOTAL_BYTES,
} from '$shared/attachments';
import { prepareChatImages } from '../conversation-submission-helpers.js';
import * as m from '$lib/paraglide/messages.js';

function file(name: string, type: string, size: number): File {
	return { name, type, size } as File;
}

describe('conversation submission attachment limits', () => {
	afterEach(() => vi.unstubAllGlobals());

	it('rejects oversized batches before reading file data', async () => {
		const reader = vi.fn();
		vi.stubGlobal('FileReader', reader);

		await expect(
			prepareChatImages([file('clip.mp4', 'video/mp4', MAX_CHAT_ATTACHMENT_TOTAL_BYTES + 1)]),
		).rejects.toThrow(m.chat_attachment_total_size_limit());
		expect(reader).not.toHaveBeenCalled();
	});

	it('enforces the file count limit with its message', async () => {
		const reader = vi.fn();
		vi.stubGlobal('FileReader', reader);

		const files = Array.from({ length: MAX_CHAT_ATTACHMENT_COUNT + 1 }, (_, index) =>
			file(`file-${index}.txt`, 'text/plain', 1),
		);
		await expect(prepareChatImages(files)).rejects.toThrow(
			m.chat_attachment_count_limit({ count: MAX_CHAT_ATTACHMENT_COUNT }),
		);
		expect(reader).not.toHaveBeenCalled();
	});

	it('retains the smaller per-file limit for non-video attachments', async () => {
		const reader = vi.fn();
		vi.stubGlobal('FileReader', reader);

		await expect(
			prepareChatImages([file('notes.txt', 'text/plain', MAX_CHAT_ATTACHMENT_FILE_BYTES + 1)]),
		).rejects.toThrow(m.chat_attachment_file_size_limit({ sizeMb: 10 }));
		expect(reader).not.toHaveBeenCalled();
	});
});
