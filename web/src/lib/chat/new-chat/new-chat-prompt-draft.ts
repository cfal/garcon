import { createRandomId } from '$lib/utils/random-id';
import { storedPreambles, type NamedPreamble } from '$lib/chat/composer/chat-draft-store.svelte.js';
import { parseChatId, type ChatId } from '$shared/chat-id';
import { createClientChatId } from '$shared/client-chat-id';
import {
	chatDraftStorageKey,
	getLocalStorageItem,
	removeLocalStorageItem,
	setLocalStorageItem,
} from '$lib/utils/local-persistence';

const SLOT_KEY = chatDraftStorageKey('new-chat');

export interface NewChatPromptDraftContent {
	readonly text: string;
	readonly attachments: readonly File[];
	readonly scripts?: readonly NamedPreamble[];
	readonly prospectiveChatId?: ChatId;
}

function storedContent(slot: string | null): Omit<NewChatPromptDraftContent, 'attachments'> {
	const content: { text: string; scripts?: readonly NamedPreamble[]; prospectiveChatId?: ChatId } = { text: '' };
	if (!slot) return content;
	try {
		const value: unknown = JSON.parse(slot);
		if (value !== null && typeof value === 'object' && 'text' in value && typeof value.text === 'string') {
			content.text = value.text;
			if ('scripts' in value) content.scripts = storedPreambles(value.scripts);
			if ('prospectiveChatId' in value) content.prospectiveChatId = parseChatId(value.prospectiveChatId);
		}
	} catch {
	}
	return content;
}

export class NewChatPromptDraftStore {
	#knownSlot: string | null = null;
	#content: Omit<NewChatPromptDraftContent, 'attachments'> = { text: '' };
	#attachments: readonly File[] = [];

	read(): NewChatPromptDraftContent {
		const slot = getLocalStorageItem(SLOT_KEY);
		if (slot !== this.#knownSlot) {
			this.#content = storedContent(slot);
			this.#attachments = [];
		}
		this.#knownSlot = slot;
		return { ...this.#content, attachments: this.#attachments };
	}

	write(
		text: string,
		attachments: readonly File[],
		scripts: readonly NamedPreamble[] = [],
		prospectiveChatId?: ChatId,
	): boolean {
		const previous = getLocalStorageItem(SLOT_KEY);
		if (previous !== this.#knownSlot) return false;
		const hasContent = Boolean(text.trim() || attachments.length || scripts.length);
		const content = {
			text,
			...(scripts.length ? { scripts } : {}),
			...(hasContent && prospectiveChatId ? { prospectiveChatId } : {}),
		};
		const next = hasContent
			? JSON.stringify({ revision: createRandomId(), ...content })
			: null;
		if (next === null) removeLocalStorageItem(SLOT_KEY);
		else setLocalStorageItem(SLOT_KEY, next);
		const observed = getLocalStorageItem(SLOT_KEY);
		if (observed !== next && observed !== previous) return false;
		this.#knownSlot = observed;
		this.#content = content;
		this.#attachments = [...attachments];
		return true;
	}

	clear(): boolean {
		return this.write('', []);
	}
}

export class NewChatPromptDraft {
	readonly #store: NewChatPromptDraftStore;
	#ownsSlot = false;
	#prospectiveChatId: ChatId | undefined;

	constructor(store: NewChatPromptDraftStore) {
		this.#store = store;
	}

	seed(prefill: string, prospectiveChatId?: ChatId): NewChatPromptDraftContent | null {
		const retained = this.#store.read();
		if (prefill) {
			this.#prospectiveChatId = prospectiveChatId;
			this.#ownsSlot =
				!retained.text.trim() && retained.attachments.length === 0 && !retained.scripts?.length;
			return null;
		}
		this.#ownsSlot = true;
		this.#prospectiveChatId = retained.prospectiveChatId;
		return retained;
	}

	ensureProspectiveChatId(): ChatId {
		return this.#prospectiveChatId ??= createClientChatId();
	}

	retain(
		text: string,
		attachments: readonly File[],
		scripts: readonly NamedPreamble[] = [],
	): void {
		if (!text.trim() && attachments.length === 0 && scripts.length === 0)
			this.#prospectiveChatId = undefined;
		if (this.#ownsSlot) {
			this.#ownsSlot = this.#store.write(text, attachments, scripts, this.#prospectiveChatId);
		}
	}

	discardSubmitted(): void {
		if (this.#ownsSlot) this.#store.clear();
		this.#ownsSlot = false;
	}
}
