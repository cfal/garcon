import type { ChatSessionRecord } from './chat-session-types.js';
import type { ChatSessionsPort } from './chat-sessions-contract.js';

export type ChatSettingsPatch = Partial<
	Pick<
		ChatSessionRecord,
		| 'model'
		| 'apiProviderId'
		| 'modelEndpointId'
		| 'modelProtocol'
		| 'permissionMode'
		| 'thinkingMode'
		| 'agentSettings'
	>
>;
export type ChatModelRoutePatch = Pick<
	ChatSettingsPatch,
	'model' | 'apiProviderId' | 'modelEndpointId' | 'modelProtocol'
>;
export type ChatSetting = 'model' | 'permissionMode' | 'thinkingMode' | 'agentSettings';

const MODEL_KEYS: readonly string[] = [
	'model',
	'apiProviderId',
	'modelEndpointId',
	'modelProtocol',
];

interface SettingMutation {
	epoch: string | undefined;
	confirmed: ChatSettingsPatch;
	latest: symbol;
}

interface ChatWrites {
	readonly epoch: string | undefined;
	readonly failed: Set<ChatSetting>;
	failedModel: ChatModelRoutePatch | null;
	model: ChatModelRoutePatch;
	settled: Promise<boolean>;
}

function readPatch(source: Partial<ChatSettingsPatch>, keys: readonly string[]): ChatSettingsPatch {
	return Object.fromEntries(keys.map((key) => [key, source[key as keyof ChatSettingsPatch]]));
}

function sameModel(left: ChatModelRoutePatch, right: ChatModelRoutePatch): boolean {
	return (
		left.model === right.model &&
		(left.apiProviderId ?? null) === (right.apiProviderId ?? null) &&
		(left.modelEndpointId ?? null) === (right.modelEndpointId ?? null) &&
		(left.modelProtocol ?? null) === (right.modelProtocol ?? null)
	);
}

export class ChatSettingsMutations {
	#mutations = new Map<string, SettingMutation>();
	#writes = new Map<string, ChatWrites>();

	pendingFor(chatId: string): Promise<boolean> | null {
		return this.#writes.has(chatId) ? this.#settle(chatId) : null;
	}

	modelRouteUncertain(chatId: string, epoch: string | undefined, route: ChatModelRoutePatch): void {
		const writes = this.#writes.get(chatId);
		if (!writes || writes.epoch !== epoch) return;
		writes.failedModel = route;
	}

	async #settle(chatId: string): Promise<boolean> {
		let accepted = true;
		let tracked: ChatWrites | undefined;
		let ok = true;
		while (true) {
			const writes = this.#writes.get(chatId);
			if (!writes) return accepted && ok;
			if (writes !== tracked) {
				accepted = accepted && ok;
				tracked = writes;
			}
			ok = await writes.settled;
		}
	}

	change(
		chatId: string,
		setting: ChatSetting,
		patch: ChatSettingsPatch,
		options: {
			sessions: Pick<ChatSessionsPort, 'byId' | 'quietRefreshChats'>;
			request: (
				epoch: string | undefined,
				confirmedModel: ChatModelRoutePatch | undefined,
			) => Promise<ChatSettingsPatch>;
			apply: (patch: ChatSettingsPatch) => void;
			onFailure: (error: unknown) => void;
		},
	): void {
		const { sessions, request, apply, onFailure } = options;
		const chat = sessions.byId[chatId];
		if (!chat) return;
		const key = `${chatId}:${setting}`;
		const epoch = chat.agentOwnershipEpoch ?? undefined;
		const previous = this.#mutations.get(key);
		const token = Symbol(key);
		const mutation =
			previous && previous.epoch === epoch
				? previous
				: { epoch, confirmed: readPatch(chat, Object.keys(patch)), latest: token };
		mutation.latest = token;
		this.#mutations.set(key, mutation);
		const isLatest = () => this.#mutations.get(key) === mutation && mutation.latest === token;
		const isCurrent = () =>
			isLatest() && !!sessions.byId[chatId] && sessions.byId[chatId].agentOwnershipEpoch === epoch;
		const queued = this.#writes.get(chatId);
		const writes =
			queued && queued.epoch === epoch
				? queued
				: {
						epoch,
						failed: new Set<ChatSetting>(),
						failedModel: null,
						model: readPatch(chat, MODEL_KEYS),
						settled: queued?.settled ?? Promise.resolve(true),
					};
		apply(patch);

		const run = async () => {
			try {
				if (setting === 'model') mutation.confirmed = writes.model;
				mutation.confirmed = await request(
					epoch,
					sessions.byId[chatId] && !writes.failedModel ? writes.model : undefined,
				);
				if ('model' in mutation.confirmed) {
					writes.model = readPatch(mutation.confirmed, MODEL_KEYS);
					if (
						setting !== 'model' &&
						writes.failedModel &&
						sameModel(writes.failedModel, mutation.confirmed)
					) {
						writes.failed.delete('model');
					}
					writes.failedModel = null;
				}
				if (isLatest()) writes.failed.delete(setting);
				if (isCurrent()) apply(mutation.confirmed);
			} catch (error) {
				if (setting === 'model') writes.failedModel = patch;
				if (isLatest()) writes.failed.add(setting);
				if (isCurrent()) {
					apply(mutation.confirmed);
					onFailure(error);
				}
			} finally {
				try {
					if (isCurrent()) {
						await sessions.quietRefreshChats();
						if (isCurrent()) {
							const live = sessions.byId[chatId];
							const fields =
								setting === 'model' && !this.#mutations.has(`${chatId}:permissionMode`)
									? { ...patch, permissionMode: live.permissionMode }
									: patch;
							apply(readPatch(live, Object.keys(fields)));
						}
					}
				} finally {
					if (isLatest()) this.#mutations.delete(key);
				}
			}
		};
		const pending = queued ? queued.settled.then(run, run) : run();
		const settled = pending.then(
			() => writes.failed.size === 0,
			() => false,
		);
		writes.settled = settled;
		this.#writes.set(chatId, writes);
		void settled.then(() => {
			if (writes.settled === settled && this.#writes.get(chatId) === writes) {
				this.#writes.delete(chatId);
			}
		});
	}
}
