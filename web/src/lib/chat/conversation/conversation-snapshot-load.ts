import type { ChatLoadMessagesOptions } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { TranscriptReconnectReplayState } from '$lib/chat/transcript/transcript-reconnect-replay.js';

export interface SnapshotLoad {
	options: ChatLoadMessagesOptions;
	readonly resolve: (result: boolean | PromiseLike<boolean>) => void;
	minimumLimit: number;
	purpose: ChatLoadMessagesOptions['purpose'];
	readonly promise: Promise<boolean>;
	controller: AbortController;
	refreshRequired: boolean;
	forceRequired: boolean;
	wakeReplayWait: (() => void) | null;
}

export interface ActivePanelReconnectReplay {
	readonly token: number;
	readonly replayToken: number;
	readonly replay: TranscriptReconnectReplayState;
	readonly settled: Promise<void>;
	readonly settle: () => void;
}

export function waitForSnapshot(snapshot: Promise<unknown>, signal: AbortSignal): Promise<void> {
	if (signal.aborted) return Promise.reject(signal.reason);
	return new Promise((resolve, reject) => {
		const abort = () => {
			signal.removeEventListener('abort', abort);
			reject(signal.reason);
		};
		signal.addEventListener('abort', abort, { once: true });
		void snapshot.then(
			() => {
				signal.removeEventListener('abort', abort);
				resolve();
			},
			(error: unknown) => {
				signal.removeEventListener('abort', abort);
				reject(error);
			},
		);
	});
}
