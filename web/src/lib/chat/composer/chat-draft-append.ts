export type ChatDraftAppendResult = 'appended' | 'duplicate' | 'unavailable';

export interface ChatDraftAppendOptions {
	allowDuplicate?: boolean;
}

export type ChatDraftAppend = (block: string) => ChatDraftAppendResult;
