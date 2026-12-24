import { describe, expect, it, vi } from 'vitest';
import { ChatSettingsMutations } from '../chat-settings-mutations.js';
import type {
	ChatModelRoutePatch,
	ChatSetting,
	ChatSettingsPatch,
} from '../chat-settings-mutations.js';
import type { ChatSessionRecord } from '../chat-session-types.js';
import type { ChatSessionsPort } from '../chat-sessions-contract.js';

type SessionsSlice = Pick<ChatSessionsPort, 'byId' | 'quietRefreshChats'>;
type ChangeRequest = Parameters<ChatSettingsMutations['change']>[3]['request'];

const routeB: ChatModelRoutePatch = {
	model: 'model-b',
	apiProviderId: 'provider-b',
	modelEndpointId: 'endpoint-b',
	modelProtocol: 'openai-compatible',
};

const routeC: ChatModelRoutePatch = {
	model: 'model-c',
	apiProviderId: 'provider-c',
	modelEndpointId: 'endpoint-c',
	modelProtocol: 'openai-compatible',
};

function chatRecord(id: string, overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id,
		projectPath: '/synthetic',
		orderGroup: 'normal',
		title: `Synthetic ${id}`,
		agentId: 'claude',
		model: 'model-a',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
		parentChatId: null,
		lineage: null,
		...overrides,
	};
}

function fixture(chats: ChatSessionRecord[]) {
	const byId: Record<string, ChatSessionRecord> = Object.fromEntries(
		chats.map((chat) => [chat.id, chat]),
	);
	const sessions = {
		byId,
		quietRefreshChats: vi.fn(async () => {}),
	} satisfies SessionsSlice;
	const settings = new ChatSettingsMutations();
	const change = (
		chatId: string,
		setting: ChatSetting,
		patch: ChatSettingsPatch,
		request: ChangeRequest,
	) => {
		const onFailure = vi.fn<(error: unknown) => void>();
		settings.change(chatId, setting, patch, {
			sessions,
			request,
			apply: (next) => {
				const chat = sessions.byId[chatId];
				if (chat) Object.assign(chat, next);
			},
			onFailure,
		});
		return onFailure;
	};
	return { settings, sessions, byId, change };
}

describe('ChatSettingsMutations', () => {
	it('lets a waiting send continue after the failed model is saved with its mode', async () => {
		const { settings, byId, change } = fixture([chatRecord('chat-1')]);
		const modelReply = Promise.withResolvers<ChatSettingsPatch>();
		const seenConfirmed: (ChatModelRoutePatch | undefined)[] = [];
		const modelFail = change('chat-1', 'model', routeB, () => modelReply.promise);
		const waiting = settings.pendingFor('chat-1');
		const combinedFail = change(
			'chat-1',
			'permissionMode',
			{ permissionMode: 'plan' },
			async (_epoch, confirmed) => {
				seenConfirmed.push(confirmed);
				return { ...routeB, permissionMode: 'plan' };
			},
		);
		change('chat-1', 'thinkingMode', { thinkingMode: 'high' }, async (_epoch, confirmed) => {
			seenConfirmed.push(confirmed);
			return { thinkingMode: 'high' };
		});

		modelReply.reject(new Error('Synthetic model reply failure'));

		expect(await waiting).toBe(true);
		expect(combinedFail).not.toHaveBeenCalled();
		expect(modelFail).toHaveBeenCalledTimes(1);
		expect(seenConfirmed).toStrictEqual([undefined, routeB]);
		expect(byId['chat-1']).toMatchObject({
			model: 'model-b',
			apiProviderId: 'provider-b',
			permissionMode: 'plan',
			thinkingMode: 'high',
		});
		expect(settings.pendingFor('chat-1')).toBeNull();
	});

	it('keeps a waiting send blocked when another setting failed', async () => {
		const { settings, byId, change } = fixture([chatRecord('chat-1')]);
		const thinkingFail = change('chat-1', 'thinkingMode', { thinkingMode: 'high' }, async () => {
			throw new Error('Synthetic thinking failure');
		});
		const modelFail = change('chat-1', 'model', routeB, async () => {
			throw new Error('Synthetic model failure');
		});
		const combinedFail = change(
			'chat-1',
			'permissionMode',
			{ permissionMode: 'plan' },
			async () => ({
				...routeB,
				permissionMode: 'plan',
			}),
		);
		const waiting = settings.pendingFor('chat-1');

		expect(await waiting).toBe(false);
		expect(thinkingFail).toHaveBeenCalledTimes(1);
		expect(modelFail).toHaveBeenCalledTimes(1);
		expect(combinedFail).not.toHaveBeenCalled();
		expect(byId['chat-1']).toMatchObject({
			model: 'model-b',
			permissionMode: 'plan',
			thinkingMode: 'none',
		});
		expect(settings.pendingFor('chat-1')).toBeNull();
	});

	it('isolates batch failures and cleanup between different chats', async () => {
		const { settings, byId, change } = fixture([
			chatRecord('chat-1', { model: 'model-a' }),
			chatRecord('chat-2', { model: 'other-a' }),
		]);
		const otherRouteB: ChatModelRoutePatch = { ...routeB, model: 'other-b' };
		const first = Promise.withResolvers<ChatSettingsPatch>();
		const second = Promise.withResolvers<ChatSettingsPatch>();
		const firstFail = change('chat-1', 'model', routeB, () => first.promise);
		const secondFail = change('chat-2', 'model', otherRouteB, () => second.promise);
		const firstBatch = settings.pendingFor('chat-1');
		const secondBatch = settings.pendingFor('chat-2');

		first.reject(new Error('Synthetic chat-1 failure'));

		expect(await firstBatch).toBe(false);
		expect(settings.pendingFor('chat-1')).toBeNull();
		expect(settings.pendingFor('chat-2')).not.toBeNull();
		expect(secondFail).not.toHaveBeenCalled();
		expect(firstFail).toHaveBeenCalledTimes(1);
		expect(byId['chat-1'].model).toBe('model-a');
		expect(byId['chat-2'].model).toBe('other-b');

		second.resolve(otherRouteB);
		expect(await secondBatch).toBe(true);
		expect(byId['chat-2'].model).toBe('other-b');
		expect(byId['chat-1'].model).toBe('model-a');
		expect(settings.pendingFor('chat-1')).toBeNull();
		expect(settings.pendingFor('chat-2')).toBeNull();
	});

	it('keeps a replaced ownership epoch isolated from a late failing old batch', async () => {
		const { settings, sessions, byId, change } = fixture([chatRecord('chat-1')]);
		const routeNext: ChatModelRoutePatch = { ...routeB, model: 'model-next' };
		const oldRequest = Promise.withResolvers<ChatSettingsPatch>();
		const oldFail = change('chat-1', 'model', routeB, () => oldRequest.promise);

		Object.assign(byId['chat-1'], { agentOwnershipEpoch: 'epoch-2', model: 'epoch-2-model' });
		const newRequest = Promise.withResolvers<ChatSettingsPatch>();
		const newStarted = Promise.withResolvers<void>();
		const newFail = change('chat-1', 'model', routeNext, () => {
			newStarted.resolve();
			return newRequest.promise;
		});

		oldRequest.reject(new Error('Synthetic late old epoch failure'));
		await newStarted.promise;

		expect(oldFail).not.toHaveBeenCalled();
		expect(newFail).not.toHaveBeenCalled();
		expect(sessions.quietRefreshChats).not.toHaveBeenCalled();
		expect(settings.pendingFor('chat-1')).not.toBeNull();
		expect(byId['chat-1']).toMatchObject({
			agentOwnershipEpoch: 'epoch-2',
			model: 'model-next',
		});

		newRequest.resolve(routeNext);
		expect(await settings.pendingFor('chat-1')).toBe(true);
		expect(byId['chat-1']).toMatchObject({
			agentOwnershipEpoch: 'epoch-2',
			model: 'model-next',
		});
		expect(sessions.quietRefreshChats).toHaveBeenCalledTimes(1);
		expect(settings.pendingFor('chat-1')).toBeNull();
	});

	it('treats route as unknown after a superseded model loss until a confirmed write', async () => {
		const { settings, byId, change } = fixture([chatRecord('chat-1')]);
		const lostB = Promise.withResolvers<ChatSettingsPatch>();
		const supersededSeen: (ChatModelRoutePatch | undefined)[] = [];
		const followUpSeen: (ChatModelRoutePatch | undefined)[] = [];
		change('chat-1', 'model', routeB, () => lostB.promise);
		const laterModelFail = change('chat-1', 'model', routeC, async (_epoch, confirmed) => {
			supersededSeen.push(confirmed);
			return routeC;
		});
		change('chat-1', 'permissionMode', { permissionMode: 'plan' }, async (_epoch, confirmed) => {
			followUpSeen.push(confirmed);
			return { permissionMode: 'plan' };
		});
		const batch = settings.pendingFor('chat-1');

		lostB.reject(new Error('Synthetic superseded model loss'));

		expect(await batch).toBe(true);
		expect(laterModelFail).not.toHaveBeenCalled();
		expect(supersededSeen).toStrictEqual([undefined]);
		expect(followUpSeen).toStrictEqual([routeC]);
		expect(byId['chat-1']).toMatchObject({ model: 'model-c', permissionMode: 'plan' });
		expect(settings.pendingFor('chat-1')).toBeNull();
	});
});
