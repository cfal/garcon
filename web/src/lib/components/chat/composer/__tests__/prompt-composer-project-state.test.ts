import { flushSync } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { describe, expect, it, vi } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ProjectTarget } from '$shared/project-resolution';
import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import { PromptComposerProjectState } from '../prompt-composer-project-state.svelte.js';

function chat(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/project-a',
		orderGroup: 'normal',
		title: 'Chat',
		agentId: 'claude',
		model: 'sonnet',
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
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
		...overrides,
	};
}

describe('PromptComposerProjectState', () => {
	it('retains one retry lease, hands it to completion and releases on target changes and destroy', async () => {
		const flags = new SvelteMap([['completion', false], ['changed', false]]);
		const fetchResolution = vi.fn(async (target: ProjectTarget) => ({
			target, resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		const projectResolution = new ProjectResolutionStore(fetchResolution);
		const retain = vi.spyOn(projectResolution, 'retain');
		const project = new PromptComposerProjectState({
			get selectedChat() { return chat({ projectPath: flags.get('changed') ? '/b' : '/a' }); },
			get completionDemand() { return Boolean(flags.get('completion')); },
			projectResolution,
		});
		flushSync();
		project.retry();
		project.retry();
		await vi.waitFor(() => expect(project.snapshot.kind).toBe('available'));
		expect(retain).toHaveBeenCalledOnce();
		expect(fetchResolution).toHaveBeenCalledTimes(2);
		flushSync(() => flags.set('completion', true));
		expect(project.snapshot.kind).toBe('available');
		flushSync(() => flags.set('completion', false));
		expect(project.snapshot.kind).toBe('unchecked');
		project.retry();
		const old = project.target!;
		flushSync(() => flags.set('changed', true));
		expect(projectResolution.snapshotFor(old).kind).toBe('unchecked');
		project.retry();
		expect(project.snapshot.kind).toBe('resolving');
		project.destroy();
		expect(project.snapshot.kind).toBe('unchecked');
		projectResolution.destroy();
	});

	it('forgets a retained failure after leaving and returning to a resolving target', async () => {
		const paths = new SvelteMap([['current', '/a']]);
		const projectResolution = new ProjectResolutionStore(vi.fn()
			.mockRejectedValueOnce(new Error('Interrupted'))
			.mockReturnValue(new Promise(() => {})));
		const project = new PromptComposerProjectState({
			get selectedChat() { return chat({ projectPath: paths.get('current') }); },
			completionDemand: false,
			projectResolution,
		});
		flushSync();
		const lease = projectResolution.retain(project.target!);
		await lease.resolve();
		project.retry();
		expect(project.noticeSnapshot.kind).toBe('request-failed');
		flushSync(() => paths.set('current', '/b'));
		flushSync(() => paths.set('current', '/a'));
		expect(project.noticeSnapshot.kind).toBe('resolving');
		lease.release();
		project.destroy();
		projectResolution.destroy();
	});

	it('preserves snippet path identity without triggering project resolution', () => {
		const selectedChat = chat({ projectPath: '/project ' });
		const fetchResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		const projectResolution = new ProjectResolutionStore(fetchResolution);
		const projectState = new PromptComposerProjectState({
			selectedChat,
			completionDemand: false,
			projectResolution,
		});
		try {
			const operation = projectState.snippetContext();
			expect(operation.projectPath).toBe('/project ');
			expect(fetchResolution).not.toHaveBeenCalled();
			expect(
				projectState.matchesSnippetContext(operation, {
					contextExecutorId: 'local',
					contextProjectPath: '/project ',
				}),
			).toBe(true);
			expect(
				projectState.matchesSnippetContext(operation, {
					contextExecutorId: 'local',
					contextProjectPath: '/project',
				}),
			).toBe(false);
		} finally {
			projectState.destroy();
			projectResolution.destroy();
		}
	});

	it.each([undefined, '11111111-1111-4111-8111-111111111111'])(
		'uses the pending same-executor folder for completions and snippets on %s',
		async (executorId) => {
			const selectedChat = chat({ executorId });
			let executionTarget = {
				executorId: executorId ?? 'local',
				projectPath: '/confirmed-folder',
			};
			const fetchResolution = vi.fn(async (target: ProjectTarget) => ({
				target,
				resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
			}));
			const projectResolution = new ProjectResolutionStore(fetchResolution);
			const projectState = new PromptComposerProjectState({
				selectedChat,
				get executionTarget() {
					return executionTarget;
				},
				completionDemand: false,
				projectResolution,
			});
			const target = { kind: 'path' as const, ...executionTarget };
			const lease = projectResolution.retain(target);
			try {
				expect(projectState.target).toEqual(target);
				await lease.resolve();
				expect(projectState.completionProjectPath).toBe('/confirmed-folder');
				expect(projectState.snippetContext()).toEqual({
					executorId: executionTarget.executorId,
					chatId: selectedChat.id,
					projectPath: '/confirmed-folder',
					context: { type: 'new-chat', chatId: selectedChat.id, ...executionTarget },
				});
				executionTarget = { ...executionTarget, projectPath: selectedChat.projectPath };
				expect(projectState.target).toEqual({
					kind: 'chat',
					chatId: selectedChat.id,
					executorId,
					projectPath: selectedChat.projectPath,
				});
			} finally {
				lease.release();
				projectState.destroy();
				projectResolution.destroy();
			}
		},
	);

	it('fences expansion results by executor even when the project path stays unchanged', () => {
		const projectResolution = new ProjectResolutionStore();
		let selectedChat = chat();
		const projectState = new PromptComposerProjectState({
			get selectedChat() {
				return selectedChat;
			},
			completionDemand: false,
			projectResolution,
		});
		const operation = {
			executorId: 'local',
			chatId: 'chat-1',
			projectPath: '/project-a',
			context: { type: 'chat' as const, chatId: 'chat-1' },
		};
		const response = { contextExecutorId: 'local', contextProjectPath: '/project-a' };
		expect(projectState.matchesSnippetContext(operation, response)).toBe(true);
		selectedChat = chat({ executorId: '11111111-1111-4111-8111-111111111111' });
		expect(projectState.matchesSnippetContext(operation, response)).toBe(false);
		selectedChat = chat();
		expect(
			projectState.matchesSnippetContext(operation, {
				...response,
				contextExecutorId: '11111111-1111-4111-8111-111111111111',
			}),
		).toBe(false);
		projectState.destroy();
		projectResolution.destroy();
	});
});
