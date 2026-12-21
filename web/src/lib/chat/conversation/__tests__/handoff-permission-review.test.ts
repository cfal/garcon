import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import type { PermissionConfirmation } from '$shared/permission-review';
import type { QueueEntryCreateCommandRequest } from '$shared/chat-command-contracts';
import {
	AcceptedInputSubmissionService,
	type AcceptedInputTransport,
} from '../accepted-input-submission-service.js';
import { HandoffPermissionReviews } from '../handoff-permission-review.js';
import { PendingAgentHandoffStore } from '../pending-agent-handoff-store.svelte.js';
import type { SessionControllerDeps } from '../conversation-session-controller.svelte.js';

const source = {
	agentId: 'first',
	executorId: 'local',
	projectPath: '/project',
	model: 'one',
	apiProviderId: null,
	modelEndpointId: null,
	modelProtocol: null,
	providerRevision: null,
	permissionMode: 'default',
} as const;
const target = { ...source, agentId: 'second', permissionMode: 'bypassPermissions' } as const;
const confirmation: PermissionConfirmation = {
	operation: 'queue',
	chatId: 'chat',
	requestId: 'message',
	agentOwnershipEpoch: 'epoch',
	source,
	target,
};

function setup(review = confirmation, model: string | null = source.model) {
	const sessions = {
		selectedChatId: 'chat',
		quietRefreshChats: async () => {},
		byId: { chat: { ...source, model, id: 'chat', agentOwnershipEpoch: 'epoch' } },
	};
	const pending = new PendingAgentHandoffStore();
	const selection = {
		...target,
		thinkingMode: 'none' as const,
		agentSettings: { ownerId: 'second', schemaVersion: 1, values: {} },
	};
	pending.set('chat', {
		selection,
		request: { target: selection, expectedAgentOwnershipEpoch: 'epoch' },
	});
	const reviews = new HandoffPermissionReviews({
		sessions,
		conversationUi: { pendingAgentHandoffs: pending, getExecutionControl: () => null },
	} as unknown as SessionControllerDeps);
	const send = vi
		.fn<(request: QueueEntryCreateCommandRequest) => Promise<string>>()
		.mockRejectedValueOnce(
			new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
				permissionReview: {
					confirmation: review,
					supportedModes: ['default', 'bypassPermissions'],
				},
			}),
		)
		.mockResolvedValue('accepted');
	const submit = () =>
		reviews.review(
			{
				clientMessageId: 'message',
				clientRequestId: 'request',
				chatId: 'chat',
				content: 'text',
				transcriptViewId: 'view',
				handoff: pending.get('chat')?.request,
			},
			send,
		);
	return { sessions, pending, reviews, submit, send };
}

describe('queued handoff permission review', () => {
	it('asks for a remembered mode and preserves both IDs on approval', async () => {
		const { reviews, submit, send } = setup();
		const result = submit();
		await vi.waitFor(() => expect(reviews.prompt).toBeTruthy());
		reviews.choose('bypassPermissions');
		await expect(result).resolves.toBe('accepted');
		expect(send).toHaveBeenCalledTimes(2);
		expect(send.mock.calls[1][0]).toEqual({
			...send.mock.calls[0][0],
			permissionConfirmation: confirmation,
		});
	});

	it('uses a deliberate selection only for the same target', async () => {
		const { pending, submit, send } = setup();
		send.mockReset().mockResolvedValue('accepted');
		pending.patch(
			'chat',
			{ permissionMode: 'bypassPermissions' },
			{
				source,
				tailId: null,
				catalog: () => ({ isValidated: true, apiProviderCatalog: [] }),
			},
		);
		await expect(submit()).resolves.toBe('accepted');
		expect(send).toHaveBeenCalledOnce();
		expect(send.mock.calls[0][0].permissionConfirmation).toEqual(confirmation);
		pending.patch('chat', { model: 'different' });
		expect(pending.get('chat')?.choice).toBeNull();
	});

	it.each([
		{ requestId: 'request' },
		{ agentOwnershipEpoch: 'other' },
		{ source: { ...source, permissionMode: 'plan' as const } },
		{ target: { ...target, providerRevision: 3 } },
	])('rejects mismatched evidence %o', async (patch) => {
		const { submit, send } = setup({ ...confirmation, ...patch });
		await expect(submit()).rejects.toMatchObject({ errorCode: 'STALE_CHAT_OWNERSHIP' });
		expect(send).toHaveBeenCalledTimes(1);
	});

	it('refuses a late approval after a chat switch', async () => {
		const { sessions, reviews, submit, send } = setup();
		const result = submit();
		await Promise.resolve();
		sessions.selectedChatId = 'other';
		reviews.choose('bypassPermissions');
		await expect(result).rejects.toMatchObject({ errorCode: 'STALE_CHAT_OWNERSHIP' });
		expect(send).toHaveBeenCalledTimes(1);
	});
});

it('binds a same-chat plan exit to the displayed route and request ID', async () => {
	const expected = {
		...confirmation,
		operation: 'run',
		requestId: 'request',
		target: { ...source, permissionMode: 'bypassPermissions' },
	} satisfies PermissionConfirmation;
	const { reviews } = setup();
	const send = vi.fn().mockResolvedValue('accepted');
	const request = {
		chatId: 'chat',
		clientRequestId: 'request',
		clientMessageId: 'message',
		transcriptViewId: 'view',
		command: 'approved',
		permissionMode: 'bypassPermissions' as const,
		model: 'one',
	};
	await expect(reviews.review(request, send, true)).resolves.toBe('accepted');
	expect(send).toHaveBeenLastCalledWith({ ...request, permissionConfirmation: expected });
});

it('shares a prepared submission and replays the approved payload after a lost reply', async () => {
	const { reviews, pending } = setup();
	const challenge = new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
		permissionReview: { confirmation, supportedModes: ['bypassPermissions'] },
	});
	const enqueue = vi
		.fn()
		.mockRejectedValueOnce(challenge)
		.mockRejectedValueOnce(new Error('lost'))
		.mockResolvedValue('accepted');
	const ids = ['request', 'message'];
	const service = new AcceptedInputSubmissionService(
		{ enqueue } as unknown as AcceptedInputTransport,
		() => ids.shift() ?? 'extra',
		reviews,
	);
	const prepared = service.enqueue({
		chatId: 'chat',
		transcriptViewId: 'view',
		content: 'text',
		handoff: pending.get('chat')?.request,
	});
	const result = prepared.submit();
	expect(prepared.submit()).toBe(result);
	await vi.waitFor(() => expect(reviews.prompt).toBeTruthy());
	reviews.choose('bypassPermissions');
	await expect(result).resolves.toBe('accepted');
	expect(enqueue).toHaveBeenCalledTimes(3);
	expect(enqueue.mock.calls[1][0]).toEqual({
		...enqueue.mock.calls[0][0],
		permissionConfirmation: confirmation,
	});
	expect(enqueue.mock.calls[2][0]).toBe(enqueue.mock.calls[1][0]);
});

it('reviews direct handoffs with the request ID and leaves ordinary runs unchanged', async () => {
	const { reviews, pending } = setup();
	const expected = { ...confirmation, operation: 'run', requestId: 'request' };
	const send = vi
		.fn()
		.mockRejectedValueOnce(
			new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
				permissionReview: { confirmation: expected, supportedModes: ['bypassPermissions'] },
			}),
		)
		.mockResolvedValue('accepted');
	const request = {
		chatId: 'chat',
		clientRequestId: 'request',
		clientMessageId: 'message',
		transcriptViewId: 'view',
		command: 'text',
		handoff: pending.get('chat')?.request,
	};
	const result = reviews.review(request, send);
	await vi.waitFor(() => expect(reviews.prompt).toBeTruthy());
	reviews.choose('bypassPermissions');
	await expect(result).resolves.toBe('accepted');
	expect(send).toHaveBeenLastCalledWith({ ...request, permissionConfirmation: expected });
	const ordinary = { ...request, handoff: undefined, clientRequestId: 'ordinary' };
	await reviews.review(ordinary, send);
	expect(send).toHaveBeenLastCalledWith(ordinary);
	expect(send).toHaveBeenCalledTimes(3);
});

it.each([null, 7])(
	'reviews leaving an offline provider with historical revision %s',
	async (providerRevision) => {
		const previous = {
			...source,
			executorId: '22222222-2222-4222-8222-222222222222',
			apiProviderId: 'old',
			modelEndpointId: 'old-endpoint',
			modelProtocol: 'openai-compatible' as const,
		};
		const expected = { ...confirmation, source: { ...previous, providerRevision } };
		const { pending, sessions, send } = setup(expected);
		Object.assign(sessions.byId.chat, previous);
		const reviews = new HandoffPermissionReviews({
			sessions,
			conversationUi: { pendingAgentHandoffs: pending, getExecutionControl: () => null },
			modelCatalogForExecutor: () => ({ isValidated: false, apiProviderCatalog: [] }),
		} as unknown as SessionControllerDeps);
		const result = reviews.review(
			{
				clientMessageId: 'message',
				clientRequestId: 'request',
				chatId: 'chat',
				content: 'text',
				transcriptViewId: 'view',
				handoff: pending.get('chat')?.request,
			},
			send,
		);
		await vi.waitFor(() => expect(reviews.prompt?.review.confirmation).toEqual(expected));
		reviews.choose('bypassPermissions');
		await result;
		expect(send.mock.calls[1][0].permissionConfirmation).toEqual(expected);
	},
);

it.each([false, true])(
	'inherits queued locations from the predecessor, switched folder %s',
	async (switched) => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const projectPath = switched ? '/switched' : source.projectPath;
		const expected = {
			...confirmation,
			source: { ...source, projectPath, executorId },
			target: { ...target, projectPath, executorId },
		};
		const { sessions, pending, send } = setup(expected);
		if (!switched) Object.assign(sessions.byId.chat, { executorId });
		const owner = {
			...source,
			projectPath: switched ? projectPath : undefined,
			executorId: switched ? executorId : undefined,
		};
		const entry = { id: 'tail', revision: 1, owner };
		const reviews = new HandoffPermissionReviews({
			sessions,
			conversationUi: {
				pendingAgentHandoffs: pending,
				getExecutionControl: () => ({ queue: { entries: [entry] } }),
			},
		} as unknown as SessionControllerDeps);
		const result = reviews.review(
			{
				clientMessageId: 'message',
				clientRequestId: 'request',
				chatId: 'chat',
				content: 'text',
				transcriptViewId: 'view',
				expectedQueueDestination: {
					agentId: source.agentId,
					executorId,
					projectPath,
					tailEntryId: 'tail',
				},
				handoff: {
					expectedAgentOwnershipEpoch: 'epoch',
					target: {
						agentId: target.agentId,
						model: target.model,
						permissionMode: target.permissionMode,
					},
				},
			},
			send,
		);
		await vi.waitFor(() => expect(reviews.prompt?.review.confirmation).toEqual(expected));
		reviews.choose('bypassPermissions');
		await result;
		expect(send.mock.calls[1][0].permissionConfirmation).toEqual(expected);
	},
);

it('rejects a different known source revision even when leaving the provider', async () => {
	const previous = {
		...source,
		apiProviderId: 'old',
		modelEndpointId: 'old-endpoint',
		modelProtocol: 'openai-compatible' as const,
	};
	const { sessions, pending, send } = setup({
		...confirmation,
		source: { ...previous, providerRevision: 9 },
	});
	Object.assign(sessions.byId.chat, previous);
	const reviews = new HandoffPermissionReviews({
		sessions,
		conversationUi: { pendingAgentHandoffs: pending, getExecutionControl: () => null },
		modelCatalogForExecutor: () => ({
			isValidated: true,
			apiProviderCatalog: [{ id: 'old', revision: 8 }],
		}),
	} as unknown as SessionControllerDeps);
	await expect(
		reviews.review(
			{
				clientMessageId: 'message',
				clientRequestId: 'request',
				chatId: 'chat',
				content: 'text',
				transcriptViewId: 'view',
				handoff: pending.get('chat')?.request,
			},
			send,
		),
	).rejects.toMatchObject({ errorCode: 'STALE_CHAT_OWNERSHIP' });
	expect(send).toHaveBeenCalledOnce();
});

it('discards a challenge that arrives after its dialog owner closed', async () => {
	const { reviews, submit, send } = setup();
	const result = submit();
	reviews.invalidate();
	await expect(result).rejects.toMatchObject({ errorCode: 'PERMISSION_REVIEW_CANCELLED' });
	expect(reviews.prompt).toBeNull();
	expect(send).toHaveBeenCalledOnce();
});

it('reviews a handoff from a chat with no stored model', async () => {
	const expected = { ...confirmation, source: { ...source, model: '' } };
	const { reviews, submit, send } = setup(expected, null);
	const result = submit();
	await vi.waitFor(() => expect(reviews.prompt?.review.confirmation).toEqual(expected));
	reviews.choose('bypassPermissions');
	await result;
	expect(send.mock.calls[1][0].permissionConfirmation).toEqual(expected);
});
