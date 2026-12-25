import { describe, expect, it, vi } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import {
	ConversationAgentSwitchService,
	type ConversationAgentSwitchDeps,
} from '../conversation-agent-switch-service.js';
import type { ExecutorHandoffDestination } from '../executor-handoff-project.svelte.js';
import type { AgentOwnerLocation } from '../effective-agent-owner.js';
import { PendingAgentHandoffStore } from '../pending-agent-handoff-store.svelte.js';
import * as m from '$lib/paraglide/messages.js';

const remote = '22222222-2222-4222-8222-222222222222';
const model = {
	agentId: 'claude',
	model: 'sonnet',
	apiProviderId: null,
	modelEndpointId: null,
	modelProtocol: null,
};

function harness() {
	const chat: ChatSessionRecord = {
		...model,
		id: 'chat-1',
		projectPath: '/local',
		orderGroup: 'normal',
		title: 'Synthetic chat',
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
	};
	const agentState: ConversationAgentSwitchDeps['agentState'] = {
		...model,
		executorId: 'local',
		projectPath: '/local',
		permissionMode: 'default',
		thinkingMode: 'none',
		setAgentId: vi.fn((id) => {
			agentState.agentId = id;
		}),
		setAgentSettings: vi.fn(),
		setModelSelection: vi.fn((selection) => {
			Object.assign(agentState, selection);
		}),
	};
	const catalog: ReturnType<ConversationAgentSwitchDeps['modelCatalogForExecutor']> = {
		getAgent: () => ({ executionPolicy: 'conversation' }),
		selectionFor: (_agentId, value) => ({ ...model, model: value }),
		selectionValueFor: (_agentId, value) => value,
	};
	const pendingHandoffs = new PendingAgentHandoffStore();
	const owner: { queued: AgentOwnerLocation | null } = { queued: null };
	const deps = {
		sessions: {
			selectedChat: chat,
			isDraft: () => chat.status === 'draft',
			patchDraftStartup: vi.fn(),
			patchChat: vi.fn(),
		},
		agentState,
		modelCatalogForExecutor: () => catalog,
		chooseDestination: vi.fn<ConversationAgentSwitchDeps['chooseDestination']>(async () => ({
			projectPath: '/remote',
			selection: model,
		})),
		commitHandoff: vi.fn<ConversationAgentSwitchDeps['commitHandoff']>(async () => undefined),
		pendingHandoffs,
		currentPendingHandoff: (chatId: string) => pendingHandoffs.get(chatId),
		restoreEffectiveOwner: vi.fn(),
		effectiveOwner: () => owner.queued ?? chat,
		handoffMustWait: vi.fn<ConversationAgentSwitchDeps['handoffMustWait']>(() => false),
		projectUnavailable: vi.fn<ConversationAgentSwitchDeps['projectUnavailable']>(() => false),
		getExecutionDefaults: (agentId: string) => ({
			permissionMode: 'default' as const,
			thinkingMode: 'none' as const,
			agentSettings: { ownerId: agentId, schemaVersion: 1, values: {} },
		}),
	} satisfies ConversationAgentSwitchDeps;
	return {
		deps,
		service: new ConversationAgentSwitchService(deps),
		chat,
		agentState,
		pendingHandoffs,
		owner,
	};
}

describe('ConversationAgentSwitchService', () => {
	it.each(['running', 'draft'] as const)('allows literal destinations only before creation (%s)', async (status) => {
		const { deps, service, chat } = harness();
		chat.status = status;
		deps.modelCatalogForExecutor().getAgent = () => ({ executionPolicy: 'literal' });
		const switching = service.switchAgent('chat-1', { agentId: 'shell', modelValue: 'sh' });
		if (status === 'draft') {
			await switching;
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledWith('chat-1', expect.objectContaining({ agentId: 'shell' }));
		} else {
			await expect(switching).rejects.toThrow(m.chat_handoff_literal_agent_unsupported());
		}
		expect(deps.commitHandoff).not.toHaveBeenCalled();
	});
	it('commits the confirmed executor and folder immediately without optimistic retargeting', async () => {
		const { deps, service, agentState } = harness();
		const confirmation = Promise.withResolvers<ExecutorHandoffDestination | null>();
		const commit = Promise.withResolvers<void>();
		deps.chooseDestination.mockReturnValueOnce(confirmation.promise);
		deps.commitHandoff.mockReturnValueOnce(commit.promise);
		const pending = service.switchAgent('chat-1', {
			executorId: remote,
			agentId: 'claude',
			modelValue: 'sonnet',
		});
		expect(deps.commitHandoff).not.toHaveBeenCalled();
		confirmation.resolve({ projectPath: '/remote', selection: model });
		await vi.waitFor(() =>
			expect(deps.commitHandoff).toHaveBeenCalledWith('chat-1', {
				expectedAgentOwnershipEpoch: 'epoch-1',
				target: {
					...model,
					executorId: remote,
					projectPath: '/remote',
					permissionMode: 'default',
					thinkingMode: 'none',
					agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				},
			}),
		);
		expect(agentState.executorId).toBe('local');
		expect(deps.sessions.patchChat).not.toHaveBeenCalled();
		commit.resolve();
		await pending;
	});

	it.each(['cancel', 'chat-switch', 'owner-change', 'superseded'])(
		'does not commit a cancelled or obsolete confirmation: %s',
		async (reason) => {
			const { deps, service, chat } = harness();
			const confirmation = Promise.withResolvers<ExecutorHandoffDestination | null>();
			deps.chooseDestination.mockReturnValueOnce(confirmation.promise);
			const pending = service.switchAgent('chat-1', {
				executorId: remote,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			if (reason === 'chat-switch') deps.sessions.selectedChat = { ...chat, id: 'chat-2' };
			if (reason === 'owner-change')
				deps.sessions.selectedChat = { ...chat, agentOwnershipEpoch: 'epoch-2' };
			if (reason === 'superseded')
				await service.switchAgent('chat-1', {
					executorId: 'local',
					agentId: 'claude',
					modelValue: 'sonnet',
				});
			confirmation.resolve(
				reason === 'cancel' ? null : { projectPath: '/remote', selection: model },
			);
			await pending;
			expect(deps.commitHandoff).not.toHaveBeenCalled();
		},
	);

	it('preserves the original selection when commit fails', async () => {
		const { deps, service, agentState } = harness();
		deps.commitHandoff.mockRejectedValueOnce(new Error('Synthetic rejection'));
		await expect(
			service.switchAgent('chat-1', {
				executorId: remote,
				agentId: 'claude',
				modelValue: 'sonnet',
			}),
		).rejects.toThrow('Synthetic rejection');
		expect(agentState).toMatchObject({ ...model, executorId: 'local', projectPath: '/local' });
		expect(deps.sessions.patchChat).not.toHaveBeenCalled();
	});

	it('preserves the current endpoint identity when the model catalog is incomplete', async () => {
		const { deps, service, agentState } = harness();
		Object.assign(agentState, {
			apiProviderId: 'provider-1',
			modelEndpointId: 'endpoint-1',
			modelProtocol: 'anthropic-messages',
		});
		await service.switchAgent('chat-1', {
			executorId: remote,
			agentId: 'claude',
			modelValue: 'sonnet',
		});
		expect(deps.chooseDestination).toHaveBeenCalledWith('chat-1', remote, '/local', {
			...model,
			apiProviderId: 'provider-1',
			modelEndpointId: 'endpoint-1',
			modelProtocol: 'anthropic-messages',
		});
	});

	it('lets the server preserve the durable folder for same-executor agent changes', async () => {
		const { deps, service, chat } = harness();
		chat.projectPath = '/updated';
		await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
		expect(deps.chooseDestination).not.toHaveBeenCalled();
		expect(deps.commitHandoff).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({
				target: expect.objectContaining({
					executorId: 'local',
					agentId: 'codex',
					model: 'target-model',
				}),
			}),
		);
		expect(deps.commitHandoff.mock.calls[0][1].target).not.toHaveProperty('projectPath');
	});

	it('chooses a folder for same-executor agent changes away from an unavailable project', async () => {
		const { deps, service } = harness();
		deps.projectUnavailable.mockReturnValue(true);
		deps.chooseDestination.mockResolvedValueOnce({
			projectPath: '/recovered',
			selection: { ...model, agentId: 'codex', model: 'target-model' },
		});
		await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
		expect(deps.projectUnavailable).toHaveBeenCalledWith('chat-1');
		expect(deps.chooseDestination).toHaveBeenCalledWith(
			'chat-1',
			'local',
			'/local',
			expect.objectContaining({ model: 'target-model' }),
		);
		expect(deps.commitHandoff).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({
				target: expect.objectContaining({
					executorId: 'local',
					agentId: 'codex',
					projectPath: '/recovered',
				}),
			}),
		);
	});

	it('keeps the source owner when same-executor folder recovery is cancelled', async () => {
		const { deps, service } = harness();
		deps.projectUnavailable.mockReturnValue(true);
		deps.chooseDestination.mockResolvedValueOnce(null);
		await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
		expect(deps.chooseDestination).toHaveBeenCalledOnce();
		expect(deps.commitHandoff).not.toHaveBeenCalled();
	});

	it('hands off a draft that started while the destination dialog was open', async () => {
		const { deps, service, chat } = harness();
		chat.status = 'draft';
		const confirmation = Promise.withResolvers<ExecutorHandoffDestination | null>();
		deps.chooseDestination.mockReturnValueOnce(confirmation.promise);
		const switching = service.switchAgent('chat-1', {
			executorId: remote,
			agentId: 'claude',
			modelValue: 'sonnet',
		});
		chat.status = 'running';
		confirmation.resolve({ projectPath: '/remote', selection: model });
		await switching;
		expect(deps.sessions.patchDraftStartup).not.toHaveBeenCalled();
		expect(deps.commitHandoff).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({ target: expect.objectContaining({ executorId: remote }) }),
		);
	});

	it('updates unstarted draft configuration without a server handoff', async () => {
		const { deps, service, chat, agentState } = harness();
		chat.status = 'draft';
		await service.switchAgent('chat-1', {
			executorId: remote,
			agentId: 'claude',
			modelValue: 'sonnet',
		});
		expect(deps.commitHandoff).not.toHaveBeenCalled();
		expect(agentState.executorId).toBe(remote);
		expect(deps.sessions.patchDraftStartup).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({ executorId: remote, projectPath: '/remote' }),
		);
	});

	describe('while the chat cannot hand off immediately', () => {
		const codexTarget = {
			executorId: 'local',
			agentId: 'codex',
			model: 'target-model',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
			permissionMode: 'default',
			thinkingMode: 'none',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		} as const;

		it('keeps the pick pending for the next message instead of committing', async () => {
			const { deps, service, pendingHandoffs, agentState } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
			expect(deps.commitHandoff).not.toHaveBeenCalled();
			expect(pendingHandoffs.get('chat-1')).toEqual({
				request: {
					expectedAgentOwnershipEpoch: 'epoch-1',
					target: { ...codexTarget, projectPath: '/local' },
				},
				selection: { ...codexTarget, projectPath: '/local' },
			});
			expect(agentState.agentId).toBe('claude');
		});

		it('replaces an existing pick even after the chat becomes idle', async () => {
			const { deps, service, pendingHandoffs } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
			deps.handoffMustWait.mockReturnValue(false);
			await service.switchAgent('chat-1', { agentId: 'amp', modelValue: 'smart' });
			expect(deps.commitHandoff).not.toHaveBeenCalled();
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'amp',
				model: 'smart',
			});
		});

		it('clears the pick when the effective owner is chosen again', async () => {
			const { deps, service, pendingHandoffs, owner } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			owner.queued = { agentId: 'amp', executorId: 'local' };
			await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
			expect(pendingHandoffs.get('chat-1')).not.toBeNull();
			await service.switchAgent('chat-1', { agentId: 'amp', modelValue: 'smart' });
			expect(pendingHandoffs.get('chat-1')).toBeNull();
			expect(deps.commitHandoff).not.toHaveBeenCalled();
		});

		it('lets the durable owner be picked again behind a queued switch', async () => {
			const { deps, service, pendingHandoffs, owner } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			owner.queued = { agentId: 'codex', executorId: 'local' };
			await service.switchAgent('chat-1', { agentId: 'claude', modelValue: 'sonnet' });
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'claude',
				executorId: 'local',
			});
		});

		it('names the folder when a queued switch leaves the durable executor', async () => {
			const { deps, service, pendingHandoffs, owner } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			owner.queued = { agentId: 'codex', executorId: remote };
			await service.switchAgent('chat-1', { agentId: 'amp', modelValue: 'smart' });
			expect(deps.chooseDestination).not.toHaveBeenCalled();
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'amp',
				executorId: 'local',
				projectPath: '/local',
			});
		});

		it('keeps the pending folder when returning to the active agent on the same executor', async () => {
			const { deps, service, pendingHandoffs } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			deps.projectUnavailable.mockReturnValue(true);
			deps.chooseDestination.mockResolvedValueOnce({
				projectPath: '/valid',
				selection: { ...model, agentId: 'codex', model: 'target-model' },
			});
			await service.switchAgent('chat-1', { agentId: 'codex', modelValue: 'target-model' });
			await service.switchAgent('chat-1', { agentId: 'claude', modelValue: 'sonnet' });

			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'claude', executorId: 'local', projectPath: '/valid',
			});
			expect(deps.chooseDestination).toHaveBeenCalledOnce();
		});

		it('does not apply an unavailable Local folder to the same path on a remote executor', async () => {
			const { deps, service, pendingHandoffs, owner, agentState } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			deps.projectUnavailable.mockReturnValue(true);
			agentState.executorId = remote;
			owner.queued = { agentId: 'codex', executorId: remote, projectPath: '/local' };
			await service.switchAgent('chat-1', { agentId: 'amp', modelValue: 'smart' });

			expect(deps.chooseDestination).not.toHaveBeenCalled();
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'amp', executorId: remote, projectPath: '/local',
			});
		});

		it('starts from a queued owner folder on its executor', async () => {
			const { deps, service, pendingHandoffs, owner, agentState } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			owner.queued = { agentId: 'codex', executorId: remote, projectPath: '/queued' };
			agentState.executorId = remote;
			await service.switchAgent('chat-1', { agentId: 'amp', modelValue: 'smart' });
			expect(deps.chooseDestination).not.toHaveBeenCalled();
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'amp',
				executorId: remote,
				projectPath: '/queued',
			});
		});

		it('reuses the confirmed destination of a cross-executor pick', async () => {
			const { deps, service, pendingHandoffs, agentState } = harness();
			deps.handoffMustWait.mockReturnValue(true);
			await service.switchAgent('chat-1', {
				executorId: remote,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			expect(deps.chooseDestination).toHaveBeenCalledOnce();
			agentState.executorId = remote;
			await service.switchAgent('chat-1', {
				executorId: remote,
				agentId: 'codex',
				modelValue: 'target-model',
			});
			expect(deps.chooseDestination).toHaveBeenCalledOnce();
			expect(pendingHandoffs.get('chat-1')?.request.target).toMatchObject({
				agentId: 'codex',
				executorId: remote,
				projectPath: '/remote',
			});
		});
	});
});
